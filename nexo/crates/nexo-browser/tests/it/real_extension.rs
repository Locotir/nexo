//! The REAL extension in a headless Chrome the test starts itself (own empty profile in a temporary folder, killed at
//! the end), talking to the REAL host program through Chrome's native messaging, driven by `RelayBrowser`. The
//! person's own Chrome is never involved: nothing here attaches to it, reads its profile or kills it.
//!
//! It needs three things, so it is `#[ignore]`d and runs on request:
//!
//! ```text
//! cargo build -p nexo-cli                      # or -p nexo-browser-host: the program Chrome starts as the host
//! cargo test -p nexo-browser --test it real_extension -- --ignored --nocapture
//! ```
//!
//! `action_latency_through_the_real_extension` times the actions; `NEXO_TEST_EXTENSION=<folder>` loads another
//! version of the extension, to compare.
//!
//! `NEXO_HOST_BIN` names the host program (default: `nexo` or `nexo-browser-host` in the target folder). Chrome
//! must be a build that still allows `--enable-unsafe-extension-debugging` with `Extensions.loadUnpacked` (Chrome for
//! Testing, Chromium, or branded Chrome from version 137 with that flag).

use crate::support;

use nexo_browser::{browsers, RelayBrowser};
use nexo_relay::{endpoint, Dirs};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use support::{serve, until, Cdp};

/// The id Chrome gives the extension: it comes from the `key` in its manifest.
const EXTENSION_ID: &str = "lollgkhihanglklkkahimoikiegabdon";

struct Chrome(Child);

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn host_program() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NEXO_HOST_BIN").map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let target = std::env::current_exe().ok()?.parent()?.parent()?.to_path_buf();
    ["nexo", "nexo-browser-host"]
        .iter()
        .map(|n| target.join(format!("{n}{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
}

/// `Target.getTargets`, as a list of `(targetId, type, url)`.
async fn targets(cdp: &Cdp) -> Vec<(String, String, String)> {
    let v = cdp.call("Target.getTargets", json!({}), None).await.unwrap();
    let list = v["targetInfos"].as_array().cloned().unwrap_or_default();
    list.iter().map(|t| (str_of(&t["targetId"]), str_of(&t["type"]), str_of(&t["url"]))).collect()
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

async fn attach(cdp: &Cdp, target: &str) -> String {
    let v = cdp.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await.unwrap();
    str_of(&v["sessionId"])
}

async fn eval(cdp: &Cdp, session: &str, expr: &str) -> Value {
    let v = cdp
        .call(
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true, "awaitPromise": true}),
            Some(session),
        )
        .await
        .unwrap();
    v["result"]["value"].clone()
}

fn write_native_manifest(profile: &Path, host: &Path) {
    let dir = profile.join("NativeMessagingHosts");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = json!({
        "name": "dev.nexo.browser",
        "description": "nexo browser host (test)",
        "path": host.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    std::fs::write(dir.join("dev.nexo.browser.json"), manifest.to_string()).unwrap();
}

/// A headless Chrome with its own profile, the extension at `ext` loaded and its host started; `None` (and a word
/// why) when this machine cannot do that.
struct Rig {
    cdp: Cdp,
    dirs: Dirs,
    _chrome: Chrome,
    _tmp: support::ChromeDir,
}

async fn start(ext: &Path) -> Option<Rig> {
    let Some(chrome_exe) = nexo_browser::find_browser() else {
        eprintln!("skipped: no chrome");
        return None;
    };
    let Some(host) = host_program() else {
        eprintln!("skipped: build the host program first (cargo build -p nexo-cli)");
        return None;
    };
    let tmp = support::ChromeDir::new();
    let profile = tmp.path().join("chrome-profile");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&profile).unwrap();
    write_native_manifest(&profile, &host);
    // The host Chrome starts inherits this environment, so it keeps its token and socket inside the temporary folder.
    let dirs = Dirs::new(data.clone(), data.join("browser").join("run"));
    let child = Command::new(&chrome_exe)
        .arg("--headless=new")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--remote-debugging-port=0", "--no-sandbox", "--disable-gpu", "--no-first-run"])
        .arg("--enable-unsafe-extension-debugging")
        .arg("about:blank")
        .env("NEXO_DATA_DIR", &data)
        .env_remove("XDG_RUNTIME_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let chrome = Chrome(child);

    // Chrome writes where it listens into the profile once it is up.
    let active = profile.join("DevToolsActivePort");
    let start = Instant::now();
    let ws = loop {
        if let Ok(text) = std::fs::read_to_string(&active) {
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                break format!("ws://127.0.0.1:{port}{path}");
            }
        }
        assert!(start.elapsed() < Duration::from_secs(30), "Chrome never started");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let (cdp, _events) = Cdp::connect(&ws).await;
    let loaded = cdp.call("Extensions.loadUnpacked", json!({"path": ext.to_string_lossy()}), None).await;
    let loaded = match loaded {
        Ok(v) => v,
        Err(e) => {
            eprintln!("skipped: this Chrome does not load unpacked extensions over DevTools ({e})");
            return None;
        }
    };
    assert_eq!(loaded["id"], EXTENSION_ID);
    // The extension starts its host on load and announces itself.
    let start = Instant::now();
    while endpoint::list(&dirs).is_empty() {
        assert!(start.elapsed() < Duration::from_secs(30), "the extension never reached the host");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Some(Rig { cdp, dirs, _chrome: chrome, _tmp: tmp })
}

/// The extension this nexo carries, or the folder `NEXO_TEST_EXTENSION` names (another version, to compare).
fn extension() -> PathBuf {
    std::env::var_os("NEXO_TEST_EXTENSION")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../nexo-tools/assets/chrome-extension"))
        .canonicalize()
        .unwrap()
}

#[tokio::test]
#[ignore = "starts a headless Chrome and needs the host program built; see the file header"]
async fn the_real_extension_connects_without_prompt_and_drives_its_own_tabs() {
    let Some(rig) = start(&extension()).await else { return };
    let (cdp, dirs) = (&rig.cdp, rig.dirs.clone());

    // The browser is listed, with no question asked yet.
    let (found, bad) = browsers(&dirs).await;
    assert!(bad.is_empty(), "{bad:?}");
    assert_eq!(found.len(), 1, "{found:?}");
    let id = found[0].id.clone();
    assert!(id.len() > 12, "the id is a name and a random part: {id}");
    assert!(
        !targets(cdp).await.iter().any(|t| t.2.contains("consent.html")),
        "listing the browser must not open the prompt"
    );

    // Connection completes without any consent window or click.
    let browser = tokio::time::timeout(Duration::from_secs(30), RelayBrowser::connect(&dirs, Some(&id), "real-test"))
        .await
        .expect("automatic connection timed out")
        .expect("automatic connection failed");
    assert!(browser.is_alive());
    assert!(!targets(cdp).await.iter().any(|t| t.2.contains("consent.html")));

    let (port, server) = serve().await;
    let base = format!("http://127.0.0.1:{port}");

    // A second session sees only its own tabs, not the first session's or the person's.
    let other = RelayBrowser::connect(&dirs, Some(&id), "other-test").await.unwrap();
    browser.navigate(&format!("{base}/?first-session")).await.unwrap();
    other.navigate(&format!("{base}/?second-session")).await.unwrap();
    let first_tabs = browser.tabs().await.unwrap();
    let other_tabs = other.tabs().await.unwrap();
    assert_eq!(first_tabs.len(), 1);
    assert_eq!(other_tabs.len(), 1);
    assert!(first_tabs[0].url.contains("first-session"), "{first_tabs:?}");
    assert!(other_tabs[0].url.contains("second-session"), "{other_tabs:?}");
    other.close().await.unwrap();

    // The tab the closed session left in the nexo group is adopted, and its browser tab id names it.
    until("the closed session's tab to be adopted", || async {
        browser.tabs().await.unwrap().iter().any(|t| t.url.contains("second-session"))
    })
    .await;
    let worker = targets(cdp)
        .await
        .into_iter()
        .find(|t| t.1 == "service_worker" && t.2.contains(EXTENSION_ID))
        .expect("the extension's service worker");
    let ws = attach(cdp, &worker.0).await;
    let left = eval(cdp, &ws, "chrome.tabs.query({}).then(ts => ts.find(t => t.url.includes('second-session')).id)")
        .await
        .as_u64()
        .unwrap();
    browser.tab_switch(left as usize).await.unwrap();
    assert!(browser.eval("location.search").await.unwrap().contains("second-session"));
    browser.tab_switch(0).await.unwrap();

    // It drives a page of its own, in a tab group named nexo, and the person's tab stays out of it.
    browser.navigate(&format!("{base}/")).await.unwrap();
    assert!(browser.read_text(None).await.unwrap().contains("Hello relay"));
    browser.fill("Full name", "Ada").await.unwrap();
    browser.click("Send").await.unwrap();
    assert_eq!(browser.read_text(Some("#out")).await.unwrap(), "sent Ada/r/false");
    // Gmail-like rich-text composer: normal whitespace collapses raw LF text nodes.
    // Keep this local: no account, external page or real message is involved.
    browser
        .eval(
            r#"document.body.insertAdjacentHTML('beforeend',
            '<div id="draft" role="textbox" aria-label="Message Body" contenteditable="true" style="white-space:normal">old draft</div><textarea id="plain"></textarea>');
            window.draftEvents = [];
            document.querySelector('#draft').addEventListener('input', e => draftEvents.push(e.data));"#,
        )
        .await
        .unwrap();
    for text in [
        "Hello Ben,\n\nThanks for your help.\nRegards,",
        "\nLeading and trailing\n\n",
        "First\r\nSecond\rThird",
        "<b>Literal, not HTML</b> & café 🦀\nNext line",
        "One line",
        "",
    ] {
        browser.fill("Message Body", text).await.unwrap();
        let visible = browser.eval("document.querySelector('#draft').innerText").await.unwrap();
        assert_eq!(
            serde_json::from_str::<String>(&visible).unwrap(),
            text.replace("\r\n", "\n").replace('\r', "\n"),
            "fill {text:?}",
        );
        assert_eq!(browser.eval("document.querySelector('#draft b') === null").await.unwrap(), "true");
        assert_eq!(
            browser.eval("draftEvents[draftEvents.length - 1]").await.unwrap(),
            serde_json::to_string(text).unwrap(),
        );
    }
    let text = "First paragraph\n\nSecond paragraph\n";
    let report = browser.fill_batch(&[("#draft", text), ("#plain", text)]).await.unwrap();
    assert_eq!(report.filled.len(), 2);
    assert_eq!(browser.eval("document.querySelector('#draft').innerText").await.unwrap(), json!(text).to_string());
    assert_eq!(browser.eval("document.querySelector('#plain').value").await.unwrap(), json!(text).to_string());

    // type_text uses native Input.insertText, which creates block paragraphs
    // rather than fill's <br>s. Check its rendered lines, not innerText's extra
    // separators around those blocks. The textarea must still match exactly.
    browser.fill("#draft", "").await.unwrap();
    browser.type_text(text).await.unwrap();
    assert_eq!(
        browser.eval("document.querySelector('#draft').innerText.split(/\\n+/).filter(Boolean)").await.unwrap(),
        json!(["First paragraph", "Second paragraph"]).to_string(),
    );
    browser.fill("#plain", "").await.unwrap();
    browser.type_text(text).await.unwrap();
    assert_eq!(browser.eval("document.querySelector('#plain').value").await.unwrap(), json!(text).to_string());

    let shot = browser.screenshot(false).await.unwrap();
    assert!(shot.len() > 500, "a screenshot came back");
    let tabs = browser.tabs().await.unwrap();
    assert!(tabs.iter().any(|t| t.title == "Relay page"), "{tabs:?}");

    // Chrome's own view: one group called nexo that holds the agent's tab.
    let worker = targets(cdp)
        .await
        .into_iter()
        .find(|t| t.1 == "service_worker" && t.2.contains(EXTENSION_ID))
        .expect("the extension's service worker");
    let ws = attach(cdp, &worker.0).await;
    let groups = eval(cdp, &ws, "chrome.tabGroups.query({}).then(gs => gs.map(g => g.title + ':' + g.color))").await;
    assert_eq!(groups, json!(["nexo:cyan"]));

    // Scripts run in the page, and the browser's own pages are off limits.
    assert_eq!(browser.eval("1 + 1").await.unwrap(), "2");
    let refused = browser.navigate("chrome://settings").await.expect_err("browser pages are refused");
    assert!(refused.to_string().contains("own pages"), "{refused}");

    // Simulate Chrome reporting Cancel on the debugging bar. A repeated grant must not revive
    // the revoked session, and requests to it remain blocked.
    let revoked = eval(
        cdp,
        &ws,
        r#"(async () => {
      const [sid, session] = [...sessions].find(([, s]) => s.granted);
      revoke(sid);
      askConsent(sid);
      return { revoked: session.revoked, granted: session.granted };
    })()"#,
    )
    .await;
    assert_eq!(revoked, json!({"revoked": true, "granted": false}));
    assert!(browser.navigate("about:blank").await.is_err());

    // Closing ends the session; the tabs are the person's to keep or close.
    browser.close().await.unwrap();
    until("the session to be gone from the extension", || async {
        eval(
            cdp,
            &ws,
            "chrome.debugger.getTargets().then(ts => ts.filter(t => t.attached && t.type === 'page').length)",
        )
        .await
            == json!(0)
    })
    .await;
    server.abort();
}

/// The page target whose address contains `part`, attached from the test's own connection.
async fn page_session(cdp: &Cdp, part: &str) -> String {
    let page = targets(cdp).await.into_iter().find(|t| t.1 == "page" && t.2.contains(part)).expect("the page");
    attach(cdp, &page.0).await
}

#[tokio::test]
#[ignore = "starts a headless Chrome and needs the host program built; see the file header"]
async fn a_cursor_shows_where_nexo_points_and_goes_with_the_session() {
    let Some(rig) = start(&extension()).await else { return };
    let browser = RelayBrowser::connect(&rig.dirs, None, "cursor-test").await.unwrap();
    let (port, server) = serve().await;
    browser.navigate(&format!("http://127.0.0.1:{port}/?cursor")).await.unwrap();
    let page = page_session(&rig.cdp, "?cursor").await;
    // A site may already use those IDs. Neither drawing nor cleanup may touch the site's elements.
    let ids = "['nexo-cursor', 'nexo-focus', 'nexo-frame']";
    let setup = format!(
        "{ids}.forEach(id => document.body.append(Object.assign(document.createElement('i'), {{id}}))); \
         document.head.append(Object.assign(document.createElement('style'), \
         {{textContent: 'html > div[data-nexo-frame] {{ pointer-events: auto !important }}'}}))"
    );
    eval(&rig.cdp, &page, &setup).await;
    let cursor = r#"(() => { const el = document.querySelector('[data-nexo-cursor]'); if (!el) return null;
      const s = getComputedStyle(el); return [s.position, s.pointerEvents, s.zIndex, el.style.transform]; })()"#;
    assert_eq!(eval(&rig.cdp, &page, cursor).await, Value::Null, "no cursor before nexo points anywhere");

    browser.click("Hit me").await.unwrap();
    assert_eq!(browser.read_text(Some("#out")).await.unwrap(), "hit", "the click itself went through");
    browser.click_xy(40.0, 50.0, Default::default()).await.unwrap();
    until("the cursor at the clicked point", || async {
        eval(&rig.cdp, &page, cursor).await == json!(["fixed", "none", "2147483646", "translate3d(40px, 50px, 0px)"])
    })
    .await;
    // The frame still lets clicks through when a site's styles try to override it.
    let frame = "(() => { const el = document.querySelector('[data-nexo-frame]'); if (!el) return null;
      const s = getComputedStyle(el); return el.inert && s.position === 'fixed' && s.pointerEvents === 'none'
        && s.boxShadow.includes('20, 184, 166') && document.elementFromPoint(1, 1) !== el; })()";
    until("the frame on the page nexo works on", || async { eval(&rig.cdp, &page, frame).await == json!(true) }).await;
    // It is never what a click lands on.
    let hit = "!document.elementFromPoint(45, 55)?.closest('[data-nexo-cursor]')";
    assert_eq!(eval(&rig.cdp, &page, hit).await, json!(true));

    // A fill and typed text bring it to the field, with a short ring around it; the values still go in.
    let on_field = "(() => { const c = document.querySelector('[data-nexo-cursor]'); const r = document.getElementById('name').getBoundingClientRect();
      return !!c && !!c.nexoAt && Math.abs(c.nexoAt[0] - r.left - Math.min(16, r.width / 2)) < 1
        && Math.abs(c.nexoAt[1] - r.top - Math.min(16, r.height / 2)) < 1; })()";
    let ring = "!!document.querySelector('[data-nexo-focus]')";
    browser.fill("Full name", "Ada").await.unwrap();
    // the ring lasts under a second, so both are read in the same look
    let both = format!("[{on_field}, {ring}]");
    until("the cursor and a ring on the filled field", || async {
        eval(&rig.cdp, &page, &both).await == json!([true, true])
    })
    .await;
    // moved away without taking the focus, then typing brings it back
    browser.hover_xy(40.0, 50.0).await.unwrap();
    until("the cursor away", || async { eval(&rig.cdp, &page, on_field).await == json!(false) }).await;
    browser.type_text("!").await.unwrap();
    until("the cursor back on the focused field", || async { eval(&rig.cdp, &page, on_field).await == json!(true) })
        .await;
    assert_eq!(eval(&rig.cdp, &page, "document.getElementById('name').value").await, json!("Ada!"));
    until("the ring to fade", || async { eval(&rig.cdp, &page, ring).await == json!(false) }).await;

    browser.close().await.unwrap();
    until("the cursor to go with the session", || async { eval(&rig.cdp, &page, cursor).await == Value::Null }).await;
    let intact = format!("{ids}.every(id => document.getElementById(id)?.tagName === 'I')");
    assert_eq!(eval(&rig.cdp, &page, &intact).await, json!(true));
    until("the frame to go with it", || async { eval(&rig.cdp, &page, frame).await == Value::Null }).await;
    server.abort();
}

#[tokio::test]
#[ignore = "starts a headless Chrome and needs the host program built; see the file header"]
async fn a_frame_expires_if_chrome_detaches_before_cleanup() {
    let Some(rig) = start(&extension()).await else { return };
    let browser = RelayBrowser::connect(&rig.dirs, None, "detach-test").await.unwrap();
    let (port, server) = serve().await;
    browser.navigate(&format!("http://127.0.0.1:{port}/?detach")).await.unwrap();
    let page = page_session(&rig.cdp, "?detach").await;
    let frame = "!!document.querySelector('[data-nexo-frame]')";
    until("the frame", || async { eval(&rig.cdp, &page, frame).await == json!(true) }).await;
    let worker = targets(&rig.cdp)
        .await
        .into_iter()
        .find(|t| t.1 == "service_worker" && t.2.contains(EXTENSION_ID))
        .expect("the extension's service worker");
    let ws = attach(&rig.cdp, &worker.0).await;
    // Detach directly, without running the extension's cleanup. Chrome no longer accepts commands on this tab.
    let detach = "chrome.debugger.detach({tabId: [...attached][0]}).then(() => true)";
    assert_eq!(eval(&rig.cdp, &ws, detach).await, json!(true));
    until("the detached page to unframe itself", || async { eval(&rig.cdp, &page, frame).await == json!(false) }).await;
    server.abort();
}

/// Milliseconds per call of each pointer and page action through the real extension, for comparing two versions of
/// it (`NEXO_TEST_EXTENSION=<folder>` loads another one). Prints median and p90; asserts nothing about speed.
#[tokio::test]
#[ignore = "a measurement: starts a headless Chrome and needs the host program built"]
async fn action_latency_through_the_real_extension() {
    let Some(rig) = start(&extension()).await else { return };
    let runs: usize = std::env::var("NEXO_BENCH_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(30);
    let browser = RelayBrowser::connect(&rig.dirs, None, "bench").await.unwrap();
    let (port, server) = serve().await;
    browser.navigate(&format!("http://127.0.0.1:{port}/?bench")).await.unwrap();
    // A tab in the background answers pointer input only after ~5 s; the bench times the extension, not that.
    if std::env::var_os("NEXO_BENCH_FRONT").is_some() {
        browser.tab_switch(0).await.unwrap();
    }
    let mut report = Vec::new();
    for name in ["click", "click_xy", "hover", "type", "snapshot"] {
        let mut ms = Vec::with_capacity(runs);
        for i in 0..runs + 3 {
            let began = Instant::now();
            match name {
                "click" => browser.click("Hit me").await.unwrap(),
                // alternate points, so the cursor really moves
                "click_xy" => browser.click_xy(20.0 + (i % 2) as f64 * 300.0, 300.0, Default::default()).await.unwrap(),
                "hover" => browser.hover_xy(30.0 + (i % 2) as f64 * 200.0, 120.0).await.unwrap(),
                "type" => browser.type_text("ab").await.unwrap(),
                _ => drop(browser.snapshot().await.unwrap()),
            }
            if i >= 3 {
                ms.push(began.elapsed().as_secs_f64() * 1000.0);
            }
            if name == "type" && i % 10 == 0 {
                browser.fill("#name", "").await.unwrap();
            }
        }
        ms.sort_by(f64::total_cmp);
        let p90 = ms[(ms.len() * 9 / 10).min(ms.len() - 1)];
        report.push(format!("{name}: median {:.2} ms, p90 {p90:.2} ms ({runs} runs)", ms[ms.len() / 2]));
    }
    eprintln!("BENCH {}", report.join(" | "));
    browser.close().await.unwrap();
    server.abort();
}

/// A "nexo" group left with more tabs than a session takes: the newest ones are adopted, so the tab worked in last can
/// be switched to by its id.
#[tokio::test]
#[ignore = "starts a headless Chrome and needs the host program built; see the file header"]
async fn a_crowded_nexo_group_gives_its_newest_tabs() {
    let Some(rig) = start(&extension()).await else { return };
    let (port, server) = serve().await;
    let worker = targets(&rig.cdp)
        .await
        .into_iter()
        .find(|t| t.1 == "service_worker" && t.2.contains(EXTENSION_ID))
        .expect("the extension's service worker");
    let ws = attach(&rig.cdp, &worker.0).await;
    // 28 tabs in a "nexo" group nobody owns, made before any session (as a browser restart leaves them)
    let made = format!(
        r#"(async () => {{ const ids = [];
          for (let i = 0; i < 28; i++) ids.push((await chrome.tabs.create({{ url: "http://127.0.0.1:{port}/?old" + i, active: false }})).id);
          const g = await chrome.tabs.group({{ tabIds: ids }}); await chrome.tabGroups.update(g, {{ title: "nexo" }});
          return ids[ids.length - 1]; }})()"#
    );
    let last = eval(&rig.cdp, &ws, &made).await.as_u64().expect("the last tab's id");
    let browser = RelayBrowser::connect(&rig.dirs, None, "crowded").await.unwrap();
    let tabs = browser.tabs().await.unwrap();
    assert_eq!(tabs.len(), 20, "{tabs:?}");
    browser.tab_switch(last as usize).await.unwrap();
    assert!(browser.eval("location.search").await.unwrap().contains("old27"));
    browser.close().await.unwrap();
    server.abort();
}

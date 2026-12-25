//! Headless and network-free: the page is a local file.

use super::*;
use crate::record::Shots;

const PAGE: &str = r##"<!doctype html><html><body>
<h1>Nexo test page</h1>
<p>A paragraph of text.</p>
<button id="b" onclick="document.getElementById('out').textContent='clicked'">Press me</button>
<a href="#x">Plain link</a>
<div id="out">waiting</div>
</body></html>"##;

const FORM: &str = r##"<!doctype html><html><body>
<form id="f" onsubmit="event.preventDefault(); document.getElementById('res').textContent = 'sent ' + new URLSearchParams(new FormData(this)).toString();">
<label for="name">Full name</label><input id="name" name="name">
<label>Email <input id="email" name="email" type="email" placeholder="you@example.com"></label>
<textarea id="msg" name="msg" aria-label="Message"></textarea>
<label for="country">Country</label>
<select id="country" name="country"><option value="es">Spain</option><option value="us">United States</option></select>
<label><input type="checkbox" id="agree" name="agree"> I agree</label>
<button type="submit">Send</button>
</form>
<div id="res">idle</div>
<script>
window.log = [];
for (const t of ['input', 'change']) document.addEventListener(t, (e) => window.log.push(t + ':' + e.target.id));
// Started by the test right before it looks for #late, so the gap does not depend on how loaded the machine is.
window.later = () => { setTimeout(() => { const p = document.createElement('p'); p.id = 'late'; p.textContent = 'arrived'; document.body.appendChild(p); }, 600); return true; };
</script>
</body></html>"##;

#[test]
fn ref_shape() {
    assert!(is_ref("e1") && is_ref("e42"));
    assert!(!is_ref("e") && !is_ref("e1x") && !is_ref("button") && !is_ref("E1"));
}

#[test]
fn render_is_one_line_per_element() {
    let s = Snapshot {
        elements: vec![
            Element { reference: "e1".into(), role: "button".into(), name: "Submit".into() },
            Element { reference: "e2".into(), role: "link".into(), name: "say \"hi\"".into() },
        ],
    };
    assert_eq!(s.render(), "e1 button \"Submit\"\ne2 link \"say \\\"hi\\\"\"");
    assert_eq!(s.find("e2").map(|e| e.role.as_str()), Some("link"));
}

#[tokio::test]
async fn drives_a_local_page() {
    if find_browser().is_none() {
        eprintln!("skipped: no chrome");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("page.html");
    std::fs::write(&file, PAGE).unwrap();
    let url = crate::platform::file_url(&file.to_string_lossy());

    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    assert!(browser.read_text(None).await.unwrap().contains("Nexo test page"));
    assert_eq!(browser.read_text(Some("#out")).await.unwrap(), "waiting");
    assert!(matches!(browser.read_text(Some("#nope")).await, Err(Error::NotFound(_))));

    let snap = browser.snapshot().await.unwrap();
    let button = snap.elements.iter().find(|e| e.role == "button").expect("button in snapshot");
    assert_eq!(button.name, "Press me");
    assert!(snap.render().contains("button \"Press me\""));
    // A second snapshot keeps the refs.
    assert_eq!(browser.snapshot().await.unwrap(), snap);

    let shot = browser.screenshot(false).await.unwrap();
    assert_eq!(&shot[..4], b"\x89PNG");

    browser.click(&button.reference).await.unwrap();
    assert_eq!(browser.read_text(Some("#out")).await.unwrap(), "clicked");

    // Click by visible text (the link only changes the hash, so this must simply succeed).
    browser.click("Plain link").await.unwrap();
    assert!(matches!(browser.click("no such thing").await, Err(Error::NotFound(_))));

    browser.close().await.unwrap();
}

fn write_page(html: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("page.html");
    std::fs::write(&file, html).unwrap();
    let url = crate::platform::file_url(&file.to_string_lossy());
    (dir, url)
}

#[tokio::test]
async fn fills_and_submits_a_form() {
    if find_browser().is_none() {
        eprintln!("skipped: no chrome");
        return;
    }
    let (_dir, url) = write_page(FORM);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    // By CSS selector, by label text and by placeholder.
    browser.fill("#name", "Ada Lovelace").await.unwrap();
    assert_eq!(browser.eval_as::<String>("document.getElementById('name').value").await.unwrap(), "Ada Lovelace");
    browser.fill("you@example.com", "ada@example.com").await.unwrap();
    assert_eq!(browser.eval_as::<String>("document.getElementById('email').value").await.unwrap(), "ada@example.com");
    let log = browser.eval_as::<String>("JSON.stringify(window.log)").await.unwrap();
    assert!(log.contains("input:name") && log.contains("change:name"), "events not fired: {log}");

    // Refs from a snapshot keep working after fills.
    let snap = browser.snapshot().await.unwrap();
    let name_ref = snap.elements.iter().find(|e| e.name == "Full name").expect("name field").reference.clone();
    browser.fill(&name_ref, "Grace Hopper").await.unwrap();
    assert_eq!(browser.snapshot().await.unwrap(), snap);

    // Two fields at once, one missing target, one field that cannot take a value.
    let report = browser
        .fill_batch(&[("Full name", "Ada"), ("Message", "hello there"), ("No such field", "x"), ("Send", "y")])
        .await
        .unwrap();
    assert_eq!(report.filled, vec!["Full name", "Message"]);
    assert_eq!(report.missing, vec!["No such field", "Send"]);
    assert!(!report.complete());
    assert_eq!(browser.eval_as::<String>("document.getElementById('name').value").await.unwrap(), "Ada");
    assert_eq!(browser.eval_as::<String>("document.getElementById('msg').value").await.unwrap(), "hello there");

    // A form in one call, mixing text, select and checkbox.
    let all = browser.fill_batch(&[("#name", "Ada"), ("#country", "United States"), ("#agree", "true")]).await.unwrap();
    assert!(all.complete(), "{all:?}");

    browser.select("Country", "Spain").await.unwrap();
    assert_eq!(browser.eval_as::<String>("document.getElementById('country').value").await.unwrap(), "es");
    browser.select("#country", "us").await.unwrap();
    assert_eq!(browser.eval_as::<String>("document.getElementById('country').value").await.unwrap(), "us");
    assert!(matches!(browser.select("#country", "Mars").await, Err(Error::Unusable { .. })));
    assert!(matches!(browser.select("#name", "x").await, Err(Error::Unusable { .. })));
    let log = browser.eval_as::<String>("JSON.stringify(window.log)").await.unwrap();
    assert!(log.contains("change:country"), "no change on select: {log}");

    browser.set_checkbox("I agree", false).await.unwrap();
    assert!(!browser.eval_as::<bool>("document.getElementById('agree').checked").await.unwrap());
    browser.set_checkbox("#agree", true).await.unwrap();
    assert!(browser.eval_as::<bool>("document.getElementById('agree').checked").await.unwrap());
    let log = browser.eval_as::<String>("JSON.stringify(window.log)").await.unwrap();
    assert!(log.contains("change:agree"), "no change on checkbox: {log}");

    // Enter in a focused field submits the form.
    browser.fill("#name", "Ada").await.unwrap();
    browser.press("Enter").await.unwrap();
    let res = browser.read_text(Some("#res")).await.unwrap();
    assert!(res.starts_with("sent ") && res.contains("name=Ada") && res.contains("country=us"), "{res}");

    // Wait for something that arrives 600 ms after it is started, then for something that never does.
    assert!(browser.eval_as::<bool>("window.later()").await.unwrap());
    assert!(matches!(browser.read_text(Some("#late")).await, Err(Error::NotFound(_))));
    browser.wait(Wait::Selector("#late", 3_000)).await.unwrap();
    assert_eq!(browser.read_text(Some("#late")).await.unwrap(), "arrived");
    assert!(matches!(browser.wait(Wait::Selector("#never", 200)).await, Err(Error::NotFound(_))));
    browser.wait(Wait::Millis(10)).await.unwrap();

    browser.hover("Send").await.unwrap();
    browser.scroll("bottom").await.unwrap();
    browser.scroll("top").await.unwrap();
    browser.scroll("#res").await.unwrap();
    assert!(matches!(browser.scroll("#never").await, Err(Error::NotFound(_))));
    assert!(matches!(browser.fill("#never", "x").await, Err(Error::NotFound(_))));

    browser.close().await.unwrap();
}

#[tokio::test]
async fn persistent_profile_keeps_state() {
    if find_browser().is_none() {
        eprintln!("skipped: no chrome");
        return;
    }
    let (_dir, url) = write_page(PAGE);
    let profile = tempfile::tempdir().unwrap();
    let opts = || LaunchOptions { profile: Profile::Persistent(profile.path().join("p")), ..LaunchOptions::default() };

    let first = Browser::launch(opts()).await.unwrap();
    first.navigate(&url).await.unwrap();
    first.eval_as::<String>("(localStorage.setItem('seen', 'yes'), 'ok')").await.unwrap();
    first.close().await.unwrap();
    assert!(profile.path().join("p").is_dir(), "persistent profile must survive close");

    let second = Browser::launch(opts()).await.unwrap();
    second.navigate(&url).await.unwrap();
    assert_eq!(second.eval_as::<String>("localStorage.getItem('seen') || 'none'").await.unwrap(), "yes");
    second.close().await.unwrap();
}

const POWER: &str = r##"<!doctype html><html><body>
<input id="file" type="file">
<input id="many" type="file" multiple>
<input id="folder" type="file" webkitdirectory>
<input id="emptied" type="file" onchange="window.got = this.files[0].name; this.value = ''">
<input id="txt" value="select all of this">
<div id="flags">none</div>
<canvas id="cv" width="200" height="100" style="position:absolute;left:0;top:200px"></canvas>
<script>
console.log('hello from the page', 42);
console.error('something broke');
window.clicks = [];
document.getElementById('cv').addEventListener('click', (e) => window.clicks.push([e.offsetX, e.offsetY]));
document.getElementById('txt').addEventListener('keydown', (e) => {
  if (e.key === 'Tab' && e.shiftKey) document.getElementById('flags').textContent = 'shift-tab';
});
</script>
</body></html>"##;

fn skip_without_chrome() -> bool {
    let none = find_browser().is_none();
    if none {
        eprintln!("skipped: no chrome");
    }
    none
}

/// Retries `read` for up to 30 seconds; events cross a channel and may land a moment after the page ran, and a
/// busy Windows runner has been seen to take more than 10 seconds.
async fn eventually<T>(mut read: impl AsyncFnMut() -> Option<T>) -> T {
    for _ in 0..600 {
        if let Some(v) = read().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not met in time");
}

#[tokio::test]
async fn eval_console_network_and_resize() {
    if skip_without_chrome() {
        return;
    }
    let (_dir, url) = write_page(POWER);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    assert_eq!(browser.eval("1 + 2").await.unwrap(), "3");
    assert_eq!(browser.eval("({a: [1, 'x']})").await.unwrap(), r#"{"a":[1,"x"]}"#);
    assert_eq!(browser.eval("Promise.resolve('later')").await.unwrap(), "\"later\"");
    assert_eq!(browser.eval("void 0").await.unwrap(), "undefined");
    assert!(browser.eval("throw new Error('boom')").await.is_err());

    let all = eventually(async || Some(browser.console(None).await.unwrap()).filter(|c| c.len() >= 2)).await;
    let log = all.iter().find(|c| c.level == "log").expect("console.log captured");
    assert_eq!(log.text, "hello from the page 42");
    assert!(log.ts > 0.0);
    let errors = browser.console(Some("^error$")).await.unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].text, "something broke");
    assert_eq!(browser.console(Some("hello")).await.unwrap().len(), 1);
    assert!(matches!(browser.console(Some("(")).await, Err(Error::Unusable { .. })));

    let net = eventually(async || {
        Some(browser.network(None).await.unwrap()).filter(|n| n.iter().any(|e| e.status.is_some()))
    })
    .await;
    assert!(net.iter().any(|e| e.url == url && e.method == "GET"), "{net:?}");
    assert!(browser.network(Some("no-such-url")).await.unwrap().is_empty());

    browser.resize(640, 480).await.unwrap();
    assert_eq!(browser.eval("window.innerWidth").await.unwrap(), "640");
    assert_eq!(browser.eval("window.innerHeight").await.unwrap(), "480");

    browser.close().await.unwrap();
}

#[tokio::test]
async fn history_reload_and_tabs() {
    if skip_without_chrome() {
        return;
    }
    let (_a, one) = write_page("<html><body><p id=p>page one</p></body></html>");
    let (_b, two) = write_page("<html><body><p id=p>page two</p></body></html>");
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&one).await.unwrap();
    browser.navigate(&two).await.unwrap();

    browser.back().await.unwrap();
    assert_eq!(browser.read_text(Some("#p")).await.unwrap(), "page one");
    // The first history entry is the blank page the browser started on; nothing lies before it.
    browser.back().await.unwrap();
    assert!(matches!(browser.back().await, Err(Error::Unusable { .. })));
    browser.forward().await.unwrap();
    browser.forward().await.unwrap();
    assert!(matches!(browser.forward().await, Err(Error::Unusable { .. })));
    assert_eq!(browser.read_text(Some("#p")).await.unwrap(), "page two");
    browser.eval("document.title = 'changed'").await.unwrap();
    browser.reload().await.unwrap();
    assert_eq!(browser.eval("document.title").await.unwrap(), "\"\"");

    let before = browser.tabs().await.unwrap();
    assert_eq!(before.len(), 1);
    assert!(before[0].active && before[0].url == two);
    let index = browser.tab_new(&one).await.unwrap();
    assert_eq!(index, 1);
    let tabs = browser.tabs().await.unwrap();
    assert_eq!(tabs.len(), 2);
    assert!(tabs[1].active && !tabs[0].active && tabs[1].url == one);
    assert_eq!(browser.read_text(Some("#p")).await.unwrap(), "page one");
    browser.click_xy(10.0, 10.0, Modifiers::default()).await.unwrap();
    browser.eval("window.onbeforeunload = () => true; true").await.unwrap();
    browser.tab_switch(0).await.unwrap();
    assert_eq!(browser.read_text(Some("#p")).await.unwrap(), "page two");
    assert!(matches!(browser.tab_switch(5).await, Err(Error::Unusable { .. })));
    tokio::time::timeout(std::time::Duration::from_secs(5), browser.tab_close(1)).await.unwrap().unwrap();
    assert_eq!(browser.tabs().await.unwrap().len(), 1);
    assert!(matches!(browser.tab_close(0).await, Err(Error::Unusable { .. })));
    assert_eq!(browser.read_text(Some("#p")).await.unwrap(), "page two");

    browser.close().await.unwrap();
}

#[tokio::test]
async fn upload_keys_and_raw_input() {
    if skip_without_chrome() {
        return;
    }
    let (dir, url) = write_page(POWER);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    let file = dir.path().join("note.txt");
    std::fs::write(&file, "hello").unwrap();
    let one = [file.clone()];
    assert_eq!(browser.upload("#file", &one).await.unwrap(), 1);
    assert_eq!(browser.upload("#file", &one).await.unwrap(), 1, "the same file again");
    let left = "Object.keys(document.getElementById('file')).filter(k => k.startsWith('nexo')).length";
    assert_eq!(browser.eval(left).await.unwrap(), "0", "nothing of nexo stays in the page");
    assert_eq!(browser.eval("document.getElementById('file').files.length").await.unwrap(), "1");
    assert_eq!(browser.eval("document.getElementById('file').files[0].name").await.unwrap(), "\"note.txt\"");
    assert!(matches!(browser.upload("#txt", &one).await, Err(Error::Unusable { .. })));
    assert!(matches!(browser.upload("#nope", &one).await, Err(Error::NotFound(_))));
    assert!(matches!(browser.upload("#file", &[dir.path().join("missing")]).await, Err(Error::Io(_))));
    // several files, a folder with the paths inside it, and a page that takes the file and empties its input
    let second = dir.path().join("second.txt");
    std::fs::write(&second, "more").unwrap();
    let two = [file.clone(), second];
    assert_eq!(browser.upload("#many", &two).await.unwrap(), 2);
    assert!(browser.upload("#file", &two).await.unwrap_err().to_string().contains("it takes one file"));
    assert_eq!(browser.eval(left).await.unwrap(), "0", "nor after files it does not take");
    let album = dir.path().join("album");
    std::fs::create_dir_all(album.join("in")).unwrap();
    std::fs::write(album.join("a.txt"), "a").unwrap();
    std::fs::write(album.join("in/b.txt"), "b").unwrap();
    assert_eq!(browser.upload("#folder", std::slice::from_ref(&album)).await.unwrap(), 2);
    let inside = "[...document.getElementById('folder').files].map((f) => f.webkitRelativePath).sort().join()";
    assert_eq!(browser.eval(inside).await.unwrap(), "\"album/a.txt,album/in/b.txt\"");
    assert!(browser.upload("#file", &[album]).await.unwrap_err().to_string().contains("not a folder"));
    // a folder with nothing in it gives the page nothing, and that is no upload
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    // the input still has the files of the folder before
    assert!(browser.upload("#folder", &[empty]).await.unwrap_err().to_string().contains("the page got no file"));
    assert_eq!(browser.upload("#emptied", &one).await.unwrap(), 1);
    assert_eq!(browser.eval("window.got").await.unwrap(), "\"note.txt\"");

    // Ctrl+A selects the whole text of the focused field.
    browser.fill("#txt", "select all of this").await.unwrap();
    browser.eval("(() => { const t = document.getElementById('txt'); t.setSelectionRange(0, 0); })()").await.unwrap();
    browser.press("Ctrl+A").await.unwrap();
    let selected = "(() => { const t = document.getElementById('txt'); return t.selectionEnd - t.selectionStart; })()";
    assert_eq!(browser.eval(selected).await.unwrap(), "18");
    // Typing replaces the selection.
    browser.type_text("typed").await.unwrap();
    assert_eq!(browser.eval("document.getElementById('txt').value").await.unwrap(), "\"typed\"");
    // Shift+Tab reaches the page as a keydown with shiftKey set.
    browser.press("Shift+Tab").await.unwrap();
    assert_eq!(browser.read_text(Some("#flags")).await.unwrap(), "shift-tab");
    assert!(matches!(browser.press("Ctrl+NoSuchKey").await, Err(Error::Unusable { .. })));
    assert!(matches!(browser.press("Hyper+A").await, Err(Error::Unusable { .. })));

    // A raw click lands on the canvas at the given viewport point.
    browser.click_xy(50.0, 250.0, Modifiers::default()).await.unwrap();
    assert_eq!(browser.eval("JSON.stringify(window.clicks)").await.unwrap(), r#""[[50,50]]""#);

    browser.close().await.unwrap();
}

const ANIMATED: &str = r##"<!doctype html><html><body style="margin:0">
<div id="box" style="width:200px;height:120px"></div>
<script>
let n = 0;
setInterval(() => { document.getElementById('box').style.background = ['#e22', '#2e2', '#22e'][n++ % 3]; }, 40);
</script>
</body></html>"##;

#[tokio::test]
async fn records_a_gif() {
    if find_browser().is_none() {
        eprintln!("skipped: no chrome");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("anim.html");
    std::fs::write(&file, ANIMATED).unwrap();
    let out = dir.path().join("rec.gif");

    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&crate::platform::file_url(&file.to_string_lossy())).await.unwrap();
    assert!(matches!(browser.record_stop_gif(&out).await, Err(Error::Unusable { .. })));
    browser.record_start(RecordOptions::default()).await.unwrap();
    assert!(matches!(browser.record_start(RecordOptions::default()).await, Err(Error::Unusable { .. })));
    browser.wait(Wait::Millis(500)).await.unwrap();
    let summary = browser.record_stop_gif(&out).await.unwrap();

    let bytes = std::fs::read(&out).unwrap();
    assert!(bytes.starts_with(b"GIF8"));
    assert_eq!(summary.bytes, bytes.len() as u64);
    let mut decoder = gif::DecodeOptions::new().read_info(std::io::Cursor::new(&bytes)).unwrap();
    let mut frames = 0;
    while decoder.read_next_frame().unwrap().is_some() {
        frames += 1;
    }
    assert!(frames > 1, "expected several frames, got {frames}");
    assert_eq!(frames, summary.frames);

    browser.close().await.unwrap();
}

const STATIC_PAGE: &str = r##"<!doctype html><html><body style="margin:0;background:#fff">
<button id="b" style="position:absolute;left:300px;top:200px;width:120px;height:40px"
  onclick="document.body.style.background='#ddf'">Press me</button>
</body></html>"##;

/// Every frame of a GIF as RGBA pixels.
fn decode_gif(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(std::io::Cursor::new(bytes)).unwrap();
    let mut frames = Vec::new();
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        frames.push(frame.buffer.to_vec());
    }
    frames
}

fn count_pixels(frames: &[Vec<u8>], hit: impl Fn(u8, u8, u8) -> bool) -> usize {
    frames.iter().flat_map(|f| f.as_chunks::<4>().0.iter()).filter(|p| hit(p[0], p[1], p[2])).count()
}

fn orange(r: u8, g: u8, b: u8) -> bool {
    r >= 220 && (90..=170).contains(&g) && b <= 70
}

fn red(r: u8, g: u8, b: u8) -> bool {
    r >= 190 && g <= 90 && b <= 90
}

#[tokio::test]
async fn records_actions_and_draws_them_on_the_exported_gif() {
    if find_browser().is_none() {
        eprintln!("skipped: no chrome");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("static.html");
    std::fs::write(&file, STATIC_PAGE).unwrap();

    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&format!("file://{}", file.display())).await.unwrap();

    // Nothing to stop, export or clear yet; actions are ignored while nothing records.
    assert!(!browser.recording() && browser.record_info().is_none());
    assert!(matches!(browser.record_stop().await, Err(Error::Unusable { .. })));
    assert!(matches!(
        browser.record_export(dir.path().join("x.gif"), &ExportOptions::default()).await,
        Err(Error::Unusable { .. })
    ));
    assert!(matches!(browser.record_clear().await, Err(Error::Unusable { .. })));
    browser.record_note_click("click", "Press me").await;
    assert!(browser.record_info().is_none());

    browser.record_start(RecordOptions::default()).await.unwrap();
    assert!(browser.recording());
    browser.wait(Wait::Millis(250)).await.unwrap();
    // The click is logged before it happens, at the centre of the button (viewport 800x600: 300+60, 200+20).
    browser.record_note_click("click", "Press me").await;
    browser.click("Press me").await.unwrap();
    browser.record_after_action().await;
    browser.wait(Wait::Millis(300)).await.unwrap();
    browser.record_note(ActionEvent::drag("drag", 50.0, 50.0, 250.0, 120.0));
    browser.record_after_action().await;
    browser.wait(Wait::Millis(300)).await.unwrap();

    let info = browser.record_stop().await.unwrap();
    assert!(!info.running && !browser.recording());
    assert!(info.frames >= 1, "{info:?}");
    assert_eq!(info.events, 2);
    // A stopped recording logs nothing more and cannot be started over.
    browser.record_note(ActionEvent::other("late"));
    assert_eq!(browser.record_info().unwrap().events, 2);
    assert!(matches!(browser.record_start(RecordOptions::default()).await, Err(Error::Unusable { .. })));

    // Plain export: the frames as captured, no orange or red anywhere.
    let plain = dir.path().join("plain.gif");
    let s = browser.record_export(&plain, &ExportOptions::plain()).await.unwrap();
    let bytes = std::fs::read(&plain).unwrap();
    assert!(bytes.starts_with(b"GIF8") && s.bytes == bytes.len() as u64);
    let frames = decode_gif(&bytes);
    assert_eq!(frames.len(), s.frames);
    assert_eq!(count_pixels(&frames, orange), 0);
    assert_eq!(count_pixels(&frames, red), 0);

    // Clicks only: the page was still, so the circle is drawn on repeated frames, and it is orange.
    let rich = dir.path().join("rich.gif");
    let only_clicks = ExportOptions { clicks: true, ..ExportOptions::plain() };
    let s = browser.record_export(&rich, &only_clicks).await.unwrap();
    let frames = decode_gif(&std::fs::read(&rich).unwrap());
    assert!(frames.len() > 1 && frames.len() == s.frames, "{} frames", frames.len());
    assert!(count_pixels(&frames, orange) > 100, "no orange click circle");
    assert_eq!(count_pixels(&frames, red), 0, "drags were off");

    // Drags only: a red arrow, no orange.
    let drag = dir.path().join("drag.gif");
    browser.record_export(&drag, &ExportOptions { drags: true, ..ExportOptions::plain() }).await.unwrap();
    let frames = decode_gif(&std::fs::read(&drag).unwrap());
    assert!(count_pixels(&frames, red) > 100, "no red drag arrow");
    assert_eq!(count_pixels(&frames, orange), 0);

    // Everything on, at another quality, still a valid GIF of several frames.
    let all = dir.path().join("all.gif");
    let s = browser.record_export(&all, &ExportOptions { quality: 20, ..ExportOptions::default() }).await.unwrap();
    assert!(s.frames > 1 && s.millis >= 500 && decode_gif(&std::fs::read(&all).unwrap()).len() == s.frames);

    // Clearing discards it and frees the recorder for a new one.
    let cleared = browser.record_clear().await.unwrap();
    assert_eq!(cleared.events, 2);
    assert!(browser.record_info().is_none());
    browser.record_start(RecordOptions::default()).await.unwrap();
    assert!(browser.recording());
    browser.close().await.unwrap();
}

const TWO_STEPS: &str = r##"<!doctype html><html><body style="margin:0;background:#fff">
<button style="position:absolute;left:20px;top:20px;width:120px;height:40px"
  onclick="document.body.style.background='#ddf'">First</button>
<button style="position:absolute;left:20px;top:80px;width:120px;height:40px"
  onclick="document.body.style.background='#333'">Second</button>
</body></html>"##;

/// The pixel sizes of the frames the recording holds, and how many screenshots stood in for the screencast.
fn held_frames(browser: &Browser) -> (Vec<(u32, u32)>, usize) {
    let held = lock(&browser.recorder);
    let s = lock(&held.as_ref().unwrap().shared);
    (s.frames.iter().map(|f| export::png_size(&f.png).unwrap()).collect(), s.shots)
}

/// The colour of the bottom right pixel of a decoded GIF frame, where only the page background shows.
fn corner(frame: &[u8]) -> [u8; 3] {
    let p = &frame[frame.len() - 4..];
    [p[0], p[1], p[2]]
}

#[tokio::test]
async fn a_browser_that_sends_no_screencast_frames_is_recorded_with_screenshots() {
    if skip_without_chrome() {
        return;
    }
    let (dir, url) = write_page(TWO_STEPS);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    // Where the screencast works, as in the headless Chrome of Linux, it alone fills the recording: no screenshot
    // is taken at the start, after an action or at the stop.
    let cast_size = if cfg!(target_os = "linux") {
        browser.record_start(RecordOptions::default()).await.unwrap();
        browser.record_after_action().await;
        browser.record_stop().await.unwrap();
        let (sizes, shots) = held_frames(&browser);
        assert!(!sizes.is_empty() && shots == 0, "{sizes:?}, {shots} screenshots");
        browser.record_clear().await.unwrap();
        Some(sizes[0])
    } else {
        None
    };

    // Without screencast frames, the start, each action and the stop each take the page as it is.
    let silent = RecordOptions { screencast: false, ..RecordOptions::default() };
    browser.record_start(silent).await.unwrap();
    assert_eq!(browser.record_info().unwrap().frames, 1);
    for (done, button) in ["First", "Second"].into_iter().enumerate() {
        tokio::time::sleep(Duration::from_millis(200)).await;
        browser.record_note_click("click", button).await;
        browser.click(button).await.unwrap();
        browser.record_after_action().await;
        assert_eq!(browser.record_info().unwrap().frames, done + 2);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let info = browser.record_stop().await.unwrap();
    assert_eq!((info.frames, info.events), (4, 2), "{info:?}");
    // They are scaled as the screencast scales its frames, so the export takes them alike.
    let (sizes, shots) = held_frames(&browser);
    assert_eq!(shots, 4);
    assert!(sizes.iter().all(|s| *s == sizes[0]), "{sizes:?}");
    if let Some(cast) = cast_size {
        assert_eq!(sizes[0], cast);
    }

    // One GIF frame per state: the first, after each click, and the last.
    let plain = dir.path().join("silent.gif");
    let s = browser.record_export(&plain, &ExportOptions::plain()).await.unwrap();
    let frames = decode_gif(&std::fs::read(&plain).unwrap());
    assert_eq!((frames.len(), s.frames), (4, 4));
    let corners: Vec<[u8; 3]> = frames.iter().map(|f| corner(f)).collect();
    let states = [[0xff, 0xff, 0xff], [0xdd, 0xdd, 0xff], [0x33, 0x33, 0x33], [0x33, 0x33, 0x33]];
    for (got, want) in corners.iter().zip(states) {
        assert!(got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 16), "{corners:?}");
    }
    // The clicks are drawn where the buttons are on these frames too.
    let marked = dir.path().join("marked.gif");
    browser.record_export(&marked, &ExportOptions { clicks: true, ..ExportOptions::plain() }).await.unwrap();
    assert!(count_pixels(&decode_gif(&std::fs::read(&marked).unwrap()), orange) > 100, "no orange click circle");
    browser.record_clear().await.unwrap();

    // When the screenshots fail too, the export says so and why, and claims nothing about the page.
    let broken = RecordOptions { screencast: false, screenshots: Shots::Fail, ..RecordOptions::default() };
    browser.record_start(broken).await.unwrap();
    browser.record_after_action().await;
    assert_eq!(browser.record_info().unwrap().frames, 0);
    let err = browser.record_export(dir.path().join("none.gif"), &ExportOptions::plain()).await.unwrap_err();
    let Error::Unusable { reason, .. } = err else { panic!("{err}") };
    assert!(
        reason.contains("the browser sent no screencast frames")
            && reason.contains("screenshots are switched off by the test")
            && !reason.contains("did not change"),
        "{reason}"
    );
    browser.record_clear().await.unwrap();

    // A screenshot the browser leaves unanswered is the last one tried, so it holds up one action, not each one.
    let hung = RecordOptions { screencast: false, screenshots: Shots::Hang, ..RecordOptions::default() };
    browser.record_start(hung).await.unwrap();
    let begun = std::time::Instant::now();
    browser.record_after_action().await;
    browser.record_after_action().await;
    assert!(begun.elapsed() < Duration::from_millis(250), "{:?}", begun.elapsed());
    browser.record_stop().await.unwrap();
    assert_eq!(held_frames(&browser), (Vec::new(), 1));
    let err = browser.record_export(dir.path().join("hung.gif"), &ExportOptions::plain()).await.unwrap_err();
    let Error::Unusable { reason, .. } = err else { panic!("{err}") };
    assert!(reason.contains("did not answer one within 0.3 s, so no more were taken"), "{reason}");

    browser.close().await.unwrap();
}

fn el(reference: &str, role: &str, name: &str) -> Element {
    Element { reference: reference.into(), role: role.into(), name: name.into() }
}

fn refs(found: &(Vec<&Element>, usize)) -> Vec<String> {
    found.0.iter().map(|e| e.reference.clone()).collect()
}

#[test]
fn search_ranks_by_name_and_role_words() {
    let snap = Snapshot {
        elements: vec![
            el("e1", "a", "Search tips"),
            el("e2", "text", "Full name"),
            el("e3", "search", "Search Google"),
            el("e4", "button", "Search"),
            el("e5", "submit", "Sign in"),
            el("e6", "button", "Cancel"),
            el("e7", "select", "Country"),
        ],
    };
    // "box" is any text field: the search field named Search comes first, then the plain text field.
    let found = snap.search("the search box", 20);
    assert_eq!(refs(&found), ["e3", "e1", "e4", "e2"]);
    assert_eq!(found.1, 4);
    // Role words alone find the elements of that kind, in document order.
    assert_eq!(refs(&snap.search("button", 20)), ["e4", "e5", "e6"]);
    assert_eq!(refs(&snap.search("sign in button", 20))[0], "e5");
    assert_eq!(refs(&snap.search("submit", 20)), ["e5"]);
    assert_eq!(refs(&snap.search("dropdown country", 20)), ["e7"]);
    assert_eq!(refs(&snap.search("link", 20)), ["e1"]);
    // An exact name beats a longer name containing the words, even when the other has the matching role.
    assert_eq!(refs(&snap.search("search", 2)), ["e4", "e3"]);
    assert_eq!(snap.search("search", 2).1, 3);
    // Nothing matches nonsense or a query of stop words only.
    assert_eq!(snap.search("zebra", 20), (Vec::new(), 0));
    assert_eq!(snap.search("the of", 20), (Vec::new(), 0));
    assert_eq!(snap.search("", 20), (Vec::new(), 0));
}

#[tokio::test]
async fn finds_elements_of_a_real_page() {
    if skip_without_chrome() {
        return;
    }
    let (_dir, url) = write_page(FORM);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    let (hits, total) = browser.find("message box", 20).await.unwrap();
    assert!(total >= 1 && hits[0].role == "textbox" && hits[0].name == "Message", "{hits:?}");
    let (hits, _) = browser.find("send button", 20).await.unwrap();
    assert_eq!(hits[0].name, "Send");
    // The ref it returns acts like one from a snapshot.
    browser.fill(&browser.find("email", 1).await.unwrap().0[0].reference, "a@b.c").await.unwrap();
    assert_eq!(browser.eval_as::<String>("document.getElementById('email').value").await.unwrap(), "a@b.c");
    assert!(browser.find("zebra", 20).await.unwrap().0.is_empty());

    browser.close().await.unwrap();
}

const MOUSE: &str = r##"<!doctype html><html><body style="margin:0">
<div id="box" style="position:absolute;left:0;top:0;width:300px;height:200px;background:#ddd"></div>
<div id="list" style="position:absolute;left:400px;top:0;width:100px;height:100px;overflow:auto"><div style="height:1000px"></div></div>
<script>
window.ev = [];
const b = document.getElementById('box');
for (const t of ['dblclick', 'contextmenu', 'mousedown', 'mouseup', 'click', 'mousemove']) {
  b.addEventListener(t, (e) => window.ev.push([t, e.clientX, e.clientY, e.button, e.buttons, e.altKey, e.shiftKey].join(':')));
}
</script>
</body></html>"##;

async fn mouse_events(browser: &Browser) -> Vec<String> {
    let out = browser.eval("window.ev.splice(0)").await.unwrap();
    serde_json::from_str(&out).unwrap()
}

#[tokio::test]
async fn mouse_double_right_drag_hover_and_wheel() {
    if skip_without_chrome() {
        return;
    }
    let (_dir, url) = write_page(MOUSE);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();
    let none = Modifiers::default();

    browser.double_click(50.0, 60.0, none).await.unwrap();
    let ev = mouse_events(&browser).await;
    assert_eq!(ev.iter().filter(|e| e.starts_with("click:")).count(), 2, "{ev:?}");
    assert!(ev.contains(&"dblclick:50:60:0:0:false:false".to_string()), "{ev:?}");

    browser.right_click(70.0, 80.0, none).await.unwrap();
    let ev = mouse_events(&browser).await;
    assert!(ev.contains(&"mousedown:70:80:2:2:false:false".to_string()), "{ev:?}");
    assert!(ev.iter().any(|e| e.starts_with("contextmenu:70:80")), "{ev:?}");
    assert!(!ev.iter().any(|e| e.starts_with("click:")), "a right click is not a click: {ev:?}");

    // (Alt, not Ctrl: Chrome on a Mac turns Ctrl+click into a right click.)
    // Modifiers reach the page on the mouse event.
    browser.click_xy(20.0, 30.0, Modifiers::parse("alt+shift").unwrap()).await.unwrap();
    let ev = mouse_events(&browser).await;
    assert!(ev.contains(&"click:20:30:0:0:true:true".to_string()), "{ev:?}");
    browser.click_xy(20.0, 30.0, none).await.unwrap();
    assert!(mouse_events(&browser).await.contains(&"click:20:30:0:0:false:false".to_string()));

    // A drag presses at the start, moves with the button held and releases at the end.
    assert!(!browser.drag((10.0, 20.0), (210.0, 120.0), none).await.unwrap(), "nothing draggable there");
    let ev = mouse_events(&browser).await;
    assert!(ev.contains(&"mousedown:10:20:0:1:false:false".to_string()), "{ev:?}");
    assert!(ev.contains(&"mouseup:210:120:0:0:false:false".to_string()), "{ev:?}");
    let held = ev.iter().filter(|e| e.starts_with("mousemove:") && e.contains(":0:1:")).count();
    assert!(held >= 8, "{held} moves with the button held: {ev:?}");

    browser.hover_xy(150.0, 100.0).await.unwrap();
    assert!(mouse_events(&browser).await.contains(&"mousemove:150:100:0:0:false:false".to_string()));

    // The wheel scrolls what is under the pointer, and only that.
    browser.scroll_xy(450.0, 50.0, 0.0, 300.0).await.unwrap();
    let top = eventually(async || {
        let top: f64 = browser.eval("document.getElementById('list').scrollTop").await.unwrap().parse().unwrap();
        (top > 0.0).then_some(top)
    })
    .await;
    assert!(top > 0.0);
    assert_eq!(browser.eval("window.scrollY").await.unwrap(), "0");

    assert!(matches!(browser.click_xy(f64::NAN, 0.0, none).await, Err(Error::Unusable { .. })));
    assert!(matches!(browser.drag((0.0, 0.0), (f64::INFINITY, 0.0), none).await, Err(Error::Unusable { .. })));
    browser.close().await.unwrap();
}

/// A small HTTP server: `/` is a page that posts to `/api`, which answers JSON and a header.
/// Each connection gets its own thread: Chrome opens idle connections ahead of a request, and a server that read
/// one connection at a time would sit on an empty one while the real request waited behind it.
fn serve() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                // The whole request, body included: closing a socket with request bytes unread resets the connection,
                // and the browser may then lose the response it was just sent.
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    let Some((head, rest)) = text.split_once("\r\n\r\n") else {
                        if n == 0 {
                            break;
                        }
                        continue;
                    };
                    let wanted = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if rest.len() >= wanted || n == 0 {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&raw).to_string();
                let (ctype, body) = if head.starts_with("POST /api?q=ok&token=urlsecret") {
                    ("application/json", r#"{"hello":"world"}"#.to_string())
                } else {
                    (
                    "text/html",
                    "<html><body><script>document.cookie = 'sid=cookiesecret'; fetch('/api?q=ok&token=urlsecret', {method: 'POST', headers: {'X-Test': 'yes', 'Authorization': 'Bearer headersecret', 'X-Session-Id': 'sessionsecret'}, body: 'x'})</script></body></html>"
                        .to_string(),
                )
                };
                let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nX-Reply: here\r\nX-Api-Key: replysecret\r\nSet-Cookie: sid=setcookiesecret\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
                let _ = stream.write_all(reply.as_bytes());
            });
        }
    });
    format!("http://127.0.0.1:{port}/")
}

#[tokio::test]
async fn network_detail_has_headers_timing_and_body() {
    if skip_without_chrome() {
        return;
    }
    let url = serve();
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();

    let api = format!("{url}api?q=ok&token=REDACTED");
    let entry = eventually(async || {
        let list = browser.network(Some("/api")).await.unwrap();
        list.into_iter().find(|e| e.url == api && e.status.is_some() && e.duration_ms.is_some())
    })
    .await;
    assert_eq!(entry.method, "POST");
    let detail = browser.network_detail(entry.seq).await.unwrap();
    let header = |list: &[(String, String)], name: &str| {
        list.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    };
    assert_eq!(header(&detail.entry.request_headers, "x-test").as_deref(), Some("yes"));
    assert_eq!(header(&detail.entry.response_headers, "x-reply").as_deref(), Some("here"));
    // Credentials keep their names and lose their values, in headers and in the URL, in the list and the detail.
    assert_eq!(header(&detail.entry.request_headers, "authorization").as_deref(), Some(REDACTED));
    assert_eq!(header(&detail.entry.request_headers, "x-session-id").as_deref(), Some(REDACTED));
    assert_eq!(header(&detail.entry.response_headers, "x-api-key").as_deref(), Some(REDACTED));
    let everything = format!("{detail:?}{:?}", browser.network(None).await.unwrap());
    for secret in ["headersecret", "sessionsecret", "replysecret", "setcookiesecret", "cookiesecret", "urlsecret"] {
        assert!(!everything.contains(secret), "{secret} leaked: {everything}");
    }
    assert_eq!(detail.entry.status, Some(200));
    assert_eq!(detail.entry.status_text, "OK");
    assert!(detail.entry.mime.starts_with("application/json"), "{}", detail.entry.mime);
    assert!(detail.entry.duration_ms.unwrap() >= 0.0);
    assert_eq!(detail.body.as_deref(), Some(r#"{"hello":"world"}"#));
    assert_eq!(detail.body_note, None);

    // The page itself is request 1 and has an HTML body; an unknown number is not found.
    assert!(browser.network_detail(entry.seq - 1).await.unwrap().body.unwrap().contains("fetch("));
    assert!(matches!(browser.network_detail(99_999).await, Err(Error::NotFound(_))));
    browser.close().await.unwrap();
}

const DND: &str = r##"<!doctype html><html><body style="margin:0">
<div id="src" draggable="true" style="position:absolute;left:10px;top:10px;width:100px;height:50px;background:#9cf">drag me</div>
<div id="zone" style="position:absolute;left:300px;top:10px;width:200px;height:100px;background:#fc9">drop here</div>
<script>
window.log = [];
const src = document.getElementById('src'), zone = document.getElementById('zone');
src.addEventListener('dragstart', (e) => { e.dataTransfer.setData('text/plain', 'payload'); window.log.push('dragstart'); });
zone.addEventListener('dragenter', (e) => { e.preventDefault(); window.log.push('dragenter'); });
zone.addEventListener('dragover', (e) => { e.preventDefault(); });
zone.addEventListener('drop', (e) => { e.preventDefault(); window.log.push('drop:' + e.dataTransfer.getData('text/plain')); });
</script>
</body></html>"##;

#[tokio::test]
async fn drag_carries_html5_drag_and_drop() {
    if skip_without_chrome() {
        return;
    }
    let (_dir, url) = write_page(DND);
    let browser = Browser::launch(LaunchOptions::default()).await.unwrap();
    browser.navigate(&url).await.unwrap();
    let none = Modifiers::default();

    assert!(browser.drag((50.0, 30.0), (400.0, 60.0), none).await.unwrap(), "a drag and drop was started");
    let log = browser.eval("window.log.join(',')").await.unwrap();
    assert!(log.contains("dragstart") && log.contains("dragenter") && log.contains("drop:payload"), "{log}");

    // Away from anything draggable only the mouse events are sent, and the drag interception is off again.
    browser.eval("window.log.length = 0").await.unwrap();
    assert!(!browser.drag((600.0, 300.0), (650.0, 350.0), none).await.unwrap());
    assert_eq!(browser.eval("window.log.length").await.unwrap(), "0");
    assert!(browser.drag((50.0, 30.0), (400.0, 60.0), none).await.unwrap(), "and again after that");
    browser.close().await.unwrap();
}

#[test]
fn a_long_body_is_cut_with_a_note() {
    let (body, note) = cap_body("x".repeat(BODY_CAP + 5));
    assert_eq!(body.unwrap().chars().count(), BODY_CAP);
    assert_eq!(note.unwrap(), format!("cut: {BODY_CAP} of {} characters", BODY_CAP + 5));
    assert_eq!(cap_body("short".into()), (Some("short".into()), None));
}

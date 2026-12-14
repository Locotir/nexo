use super::*;
use base64::Engine;
use sha2::{Digest, Sha256};

/// Places inside `root`, with Chromium's profile folder there so it counts as installed.
#[cfg(not(windows))]
fn places(root: &Path) -> Places {
    let config = root.join("config");
    #[cfg(not(windows))]
    std::fs::create_dir_all(manifest_dir(&BROWSERS[1], &config).parent().unwrap()).unwrap();
    Places {
        config_dir: Some(config),
        manifest_dir: root.join("host"),
        extension_dir: root.join("data/chrome-extension"),
        host: root.join("bin/nexo"),
        relay: nexo_relay::Dirs::new(root.join("relay-data"), root.join("relay-run")),
        registry: false,
    }
}

#[test]
fn extension_id_is_the_one_its_key_gives() {
    let manifest: serde_json::Value = serde_json::from_str(EXTENSION_FILES[0].1).unwrap();
    let der = base64::engine::general_purpose::STANDARD.decode(manifest["key"].as_str().unwrap()).unwrap();
    let id: String =
        Sha256::digest(&der)[..16].iter().flat_map(|b| [b >> 4, b & 15]).map(|n| (b'a' + n) as char).collect();
    assert_eq!(id, EXTENSION_ID);
}

#[test]
fn extension_asks_for_what_the_design_needs_and_no_more() {
    let m: serde_json::Value = serde_json::from_str(EXTENSION_FILES[0].1).unwrap();
    assert_eq!(m["manifest_version"], 3);
    assert_eq!(m["background"]["service_worker"], "background.js");
    assert!(m["action"].is_object(), "background.js listens to chrome.action");
    let perms: Vec<&str> = m["permissions"].as_array().unwrap().iter().filter_map(|p| p.as_str()).collect();
    let mut want = vec!["alarms", "debugger", "nativeMessaging", "storage", "tabGroups", "tabs"];
    let mut got = perms.clone();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want);
    // no access to the content of sites except through the debugger the person sees, and no injected scripts
    assert!(m.get("host_permissions").is_none());
    assert!(m.get("content_scripts").is_none());
    assert!(EXTENSION_FILES[1].1.contains(&format!("\"{HOST_NAME}\"")));
}

#[test]
fn the_extension_opens_no_page_of_its_own() {
    // consent is given in nexo; the only page is the options page Chrome opens when the person asks for it
    let background = EXTENSION_FILES[1].1;
    assert!(!background.contains(".html") && !background.contains("runtime.getURL"));
    let m: serde_json::Value = serde_json::from_str(EXTENSION_FILES[0].1).unwrap();
    assert_eq!(m["options_ui"]["page"], "options.html");
    assert!(EXTENSION_FILES.iter().any(|(name, _)| *name == "options.html"));
}

#[test]
fn the_extension_brings_a_tab_to_the_front_only_when_asked() {
    let background = EXTENSION_FILES[1].1;
    // tabs open in the background, a window it makes is not focused, and no tab is raised to take a picture
    assert_eq!(background.matches("active: false").count(), 2, "both ways of opening a tab");
    assert!(background.contains("focused: false") && !background.contains("focused: true"));
    assert!(!background.contains("tabs.highlight") && !background.contains("captureVisibleTab"));
    assert!(!background.contains("drawAttention"));
    // `tabs.activate` (the agent's tab_switch) is the one place a tab becomes active
    assert_eq!(background.matches("active: true").count(), 1);
    let at = background.find("case \"tabs.activate\":").unwrap();
    let activate = background.find("active: true").unwrap();
    assert!(activate > at && activate - at < 200, "active: true outside tabs.activate");
    // a background tab is captured where it is, with a time limit and a clear word on an open dialog
    let pic = &background[background.find("async function picture").unwrap()..];
    let pic = &pic[..pic.find("\n}\n").unwrap()];
    for want in ["Emulation.setFocusEmulationEnabled", "Page.setWebLifecycleState", "within(", "dialog"] {
        assert!(pic.contains(want), "{want} missing from picture()");
    }
    // closing many tabs answers once they are gone, each with its own time limit
    let close = &background[background.find("async function closeAny").unwrap()..];
    let close = &close[..close.find("\n}\n").unwrap()];
    assert!(close.contains("within(chrome.tabs.remove(id)"), "{close}");
}

#[test]
fn every_tab_is_reached_only_with_the_option_on_and_never_through_the_debugger() {
    let background = EXTENSION_FILES[1].1;
    let options = EXTENSION_FILES.iter().find(|(n, _)| *n == "options.js").unwrap().1;
    // the same storage key on both sides, and it must be exactly true (off by default)
    assert!(background.contains("const ALL_TABS_KEY = \"allowAllTabs\""));
    assert!(options.contains("const KEY = \"allowAllTabs\""));
    assert!(background.contains("got[ALL_TABS_KEY] !== true"));
    for case in ["case \"tabs.all\":", "case \"tabs.closeAny\":"] {
        let at = background.find(case).expect(case);
        assert!(background[at..at + 80].contains("await needAllTabs();"), "{case} is not gated");
    }
    // listing reads the tab strip only; closing never touches pinned tabs, other sessions' or a window's last tab
    let all = &background[background.find("async function allTabs").unwrap()..];
    let all = &all[..all.find("\n}\n").unwrap()];
    assert!(!all.contains("debugger") && !all.contains("attach"));
    for rule in ["t.pinned", "owner !== sid", "<= 1"] {
        assert!(background.contains(rule), "{rule}");
    }
}

#[test]
fn manifest_names_the_host_and_only_our_extension() {
    let m: serde_json::Value = serde_json::from_str(&manifest_json(Path::new("/opt/nexo/nexo"))).unwrap();
    assert_eq!(m["name"], HOST_NAME);
    assert_eq!(m["type"], "stdio");
    assert_eq!(m["path"], "/opt/nexo/nexo");
    assert_eq!(m["allowed_origins"], json!([format!("chrome-extension://{EXTENSION_ID}/")]));
}

#[cfg(not(windows))]
#[test]
fn each_browser_gets_its_own_folder() {
    let base = Path::new("/cfg");
    let here: Vec<&Browser> = BROWSERS.iter().filter(|b| b.exists_here()).collect();
    let all: Vec<PathBuf> = here.iter().map(|b| manifest_dir(b, base)).collect();
    for d in &all {
        assert!(d.starts_with("/cfg") && d.ends_with("NativeMessagingHosts"), "{}", d.display());
    }
    let mut sorted = all.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), here.len(), "no two browsers share a folder");
    #[cfg(target_os = "linux")]
    assert_eq!(all[3], Path::new("/cfg/BraveSoftware/Brave-Browser/NativeMessagingHosts"));
}

#[test]
fn only_installed_browsers_are_set_up_and_chrome_is_the_fallback() {
    let two = choose(|b| b.name == "Chromium" || b.name == "Brave");
    assert_eq!(two.iter().map(|b| b.name).collect::<Vec<_>>(), ["Chromium", "Brave"]);
    let none = choose(|_| false);
    assert_eq!(none.len(), 1);
    assert_eq!(none[0].name, "Google Chrome");
}

#[test]
fn registry_output_gives_the_manifest_path() {
    let out = "\r\nHKEY_CURRENT_USER\\Software\\Google\\Chrome\\NativeMessagingHosts\\dev.nexo.browser\r\n    \
                   (Default)    REG_SZ    C:\\Users\\a b\\nexo\\chrome-host\\dev.nexo.browser.json\r\n\r\n";
    assert_eq!(registry_value(out).as_deref(), Some(r"C:\Users\a b\nexo\chrome-host\dev.nexo.browser.json"));
    assert_eq!(registry_value("ERROR: not found"), None);
}

#[cfg(not(windows))]
#[test]
fn set_up_writes_the_manifest_and_the_extension_into_the_places_it_is_given() {
    let tmp = tempfile::tempdir().unwrap();
    let p = places(tmp.path());
    let done = setup(&p).unwrap();
    assert!(done.browsers.contains(&"Chromium"), "{:?}", done.browsers);
    let file = manifest_file(&BROWSERS[1], &p).unwrap();
    let m: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(m["path"], p.host.to_string_lossy().as_ref());
    for (name, text) in EXTENSION_FILES {
        assert_eq!(std::fs::read_to_string(p.extension_dir.join(name)).unwrap(), text);
    }
    assert!(nexo_relay::token::path(&p.relay).is_file(), "the relay token is made");
    assert_eq!(done.extension_dir, p.extension_dir);
}

#[cfg(not(windows))]
#[test]
fn inspect_tells_nothing_set_up_from_set_up_and_from_a_moved_nexo() {
    let tmp = tempfile::tempdir().unwrap();
    let p = places(tmp.path());
    let before = inspect(&p);
    let chromium = |i: &ChromeInfo| i.hosts.iter().find(|h| h.browser == "Chromium").map(|h| h.state.clone());
    assert_eq!(chromium(&before), Some(ChromeHostState::Missing));
    assert_eq!(before.files, ChromeFiles::Missing);
    setup(&p).unwrap();
    let after = inspect(&p);
    assert_eq!(chromium(&after), Some(ChromeHostState::Ready));
    assert_eq!(after.files, ChromeFiles::Current);
    // nexo moved: the manifest names the old path
    let moved = Places { host: tmp.path().join("elsewhere/nexo"), ..p.clone() };
    assert_eq!(chromium(&inspect(&moved)), Some(ChromeHostState::OldPath(p.host.to_string_lossy().into_owned())));
    // an extension from another version
    std::fs::write(p.extension_dir.join("background.js"), "old").unwrap();
    assert_eq!(inspect(&p).files, ChromeFiles::Stale);
}

#[test]
fn a_browser_that_only_exists_in_the_applications_folder_is_found_there() {
    let tmp = tempfile::tempdir().unwrap();
    let apps = tmp.path().join("Applications");
    std::fs::create_dir_all(apps.join("Microsoft Edge.app")).unwrap();
    let roots = vec![tmp.path().join("none"), apps.clone()];
    let edge = BROWSERS.iter().find(|b| b.name == "Microsoft Edge").unwrap();
    let chrome = &BROWSERS[0];
    assert_eq!(find_app(edge, &roots), Some(apps.join("Microsoft Edge.app")));
    assert_eq!(find_app(chrome, &roots), None);
    // Edge is chosen and Chrome is not, though no profile folder exists yet
    let chosen = choose(|b| find_app(b, &roots).is_some());
    assert_eq!(chosen.iter().map(|b| b.name).collect::<Vec<_>>(), ["Microsoft Edge"]);
}

#[test]
fn an_application_bundle_is_opened_with_open_and_a_program_directly() {
    let c = opener_command(Path::new("/Applications/Google Chrome.app"));
    assert_eq!(c.get_program(), "open");
    let args: Vec<_> = c.get_args().collect();
    assert_eq!(args, ["-a", "/Applications/Google Chrome.app", "chrome://extensions"]);
    let c = opener_command(Path::new("/usr/bin/chromium"));
    assert_eq!(c.get_program(), "/usr/bin/chromium");
    assert_eq!(c.get_args().collect::<Vec<_>>(), ["chrome://extensions"]);
}

#[test]
fn browsers_that_only_some_systems_have_are_skipped_elsewhere() {
    let by = |n: &str| BROWSERS.iter().find(|b| b.name == n).unwrap();
    assert_eq!(by("Arc").exists_here(), cfg!(target_os = "macos"));
    assert_eq!(by("Google Chrome Canary").exists_here(), cfg!(target_os = "macos"));
    assert!(by("Google Chrome").exists_here() && by("Brave").exists_here());
    // the four stable browsers stay first, so Chrome is still the fallback
    assert_eq!(
        BROWSERS.iter().take(4).map(|b| b.name).collect::<Vec<_>>(),
        ["Google Chrome", "Chromium", "Microsoft Edge", "Brave"]
    );
}

#[cfg(not(windows))]
#[test]
fn manifest_folders_of_the_macos_browsers_are_the_ones_each_reads() {
    let base = Path::new("/Users/a/Library/Application Support");
    let mac = |n: &str| {
        let b = BROWSERS.iter().find(|b| b.name == n).unwrap();
        let sub = b.mac;
        base.join(sub).join("NativeMessagingHosts")
    };
    assert!(mac("Google Chrome").ends_with("Google/Chrome/NativeMessagingHosts"));
    assert!(mac("Arc").ends_with("Arc/User Data/NativeMessagingHosts"));
    assert!(mac("Google Chrome Canary").ends_with("Google/Chrome Canary/NativeMessagingHosts"));
    assert!(mac("Google Chrome Beta").ends_with("Google/Chrome Beta/NativeMessagingHosts"));
    assert!(mac("Microsoft Edge Dev").ends_with("Microsoft Edge Dev/NativeMessagingHosts"));
    #[cfg(target_os = "macos")]
    {
        let tmp = tempfile::tempdir().unwrap();
        let p = Places { config_dir: dirs::config_dir(), ..places(tmp.path()) };
        let f = manifest_file(&BROWSERS[0], &p).unwrap();
        assert!(f.ends_with("Library/Application Support/Google/Chrome/NativeMessagingHosts/dev.nexo.browser.json"));
    }
}

#[test]
fn the_quarantine_note_gives_the_exact_command() {
    let t = quarantine_text(Path::new("/Users/a/bin/nexo"));
    assert!(t.ends_with(r#"xattr -d com.apple.quarantine "/Users/a/bin/nexo""#), "{t}");
    assert!(quarantine_note(Path::new("/nonexistent/nexo")).is_none());
}

#[test]
fn a_refresh_rewrites_old_files_only_where_the_extension_was_set_up() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("chrome-extension");
    // never set up: nothing is created
    assert_eq!(refresh_extension(&dir), Ok(false));
    assert!(!dir.exists());
    // set up by an older nexo: brought up to this one
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), "{\"version\": \"0.3.1\"}").unwrap();
    assert_eq!(extension_files(&dir), ChromeFiles::Stale);
    assert_eq!(refresh_extension(&dir), Ok(true));
    assert_eq!(extension_files(&dir), ChromeFiles::Current);
    // already current: left alone
    assert_eq!(refresh_extension(&dir), Ok(false));
}

#[test]
fn the_cursor_never_takes_input_or_layout_and_never_holds_up_the_action() {
    let background = EXTENSION_FILES[1].1;
    let place = &background[background.find("function placeCursor").unwrap()..];
    let place = &place[..place.find("\n}\n").unwrap()];
    for want in ["position:fixed", "pointer-events:none", "z-index:2147483646", "translate3d", "prefers-reduced-motion"]
    {
        assert!(place.contains(want), "{want} missing from placeCursor()");
    }
    // the input is sent before the cursor is drawn, and the answer does not wait for the drawing
    let cmd = &background[background.find("async function command").unwrap()..];
    let cmd = &cmd[..cmd.find("\n}\n").unwrap()];
    let (send, show) = (cmd.find("sendCommand({ tabId: p.tab }, method").unwrap(), cmd.find("showCursor(").unwrap());
    assert!(send < show && !cmd.contains("await showCursor"), "{cmd}");
    // keys and typed text bring it to the focused field the same way
    for input in ["Input.insertText", "Input.dispatchKeyEvent"] {
        assert!(cmd[send..].contains(input), "{input} does not move the cursor");
    }
    // the field it points at gets a short ring drawn over the page, never a style of the page's own
    let focus = &background[background.find("function placeAtFocus").unwrap()..];
    let focus = &focus[..focus.find("\n}\n").unwrap()];
    for want in ["shadowRoot", "position:fixed", "pointer-events:none", "prefers-reduced-motion", "ring.remove()"] {
        assert!(focus.contains(want), "{want} missing from placeAtFocus()");
    }
    assert!(!focus.contains(".focus(") && !focus.contains("el.style"), "placeAtFocus() must not touch the page");
    // letting go of a tab takes the cursor away first
    let detach = &background[background.find("function detach(").unwrap()..];
    assert!(detach[..detach.find("\n}\n").unwrap()].contains("hideCursor(tab)"));
    // the page nexo works on wears a turquoise frame that is never hit and goes with the cursor
    let frame = &background[background.find("function placeFrame").unwrap()..];
    let frame = &frame[..frame.find("\n}\n").unwrap()];
    for want in [
        "position:fixed!important",
        "inset:0!important",
        "pointer-events:none!important",
        "rgba(20,184,166",
        "aria-hidden",
        "el.inert = true",
    ] {
        assert!(frame.contains(want), "{want} missing from placeFrame()");
    }
    let hide = &background[background.find("function hideCursor(").unwrap()..];
    assert!(hide[..hide.find("\n}\n").unwrap()].contains("removeMarks"));
    assert!(background.contains(r#"color: "cyan""#), "the nexo tab group is cyan, like the frame");
}

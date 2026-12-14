//! Which browser the `browser` tool drives: nexo's own headless Chrome (the default, started on first use) or the
//! person's own logged-in browser through the nexo extension. `browsers` lists them, `select_browser` picks one by id
//! and `switch_browser` asks every running browser at once. Nothing of the person's browser is controlled until they
//! click Allow in it, so these actions can wait for that click.

use std::path::Path;
use std::time::Duration;

use nexo_browser::{AnyBrowser, BrowserEntry, LaunchOptions};
use nexo_core::{ToolDisplay, ToolOutput};

use super::Action;

/// The id of the browser nexo launches itself.
const HEADLESS: &str = "headless";
/// A little over what the extension (110 s) and the host (125 s) wait for the person: a call never hangs longer.
const ASK: Duration = Duration::from_secs(150);

/// What these actions do, or `None` for any other action.
pub(super) async fn run(action: &Action<'_>, guard: &mut Option<AnyBrowser>, cwd: &Path) -> Option<ToolOutput> {
    match action {
        Action::Browsers => {
            let (found, bad) = AnyBrowser::available().await;
            let out = ToolOutput::ok(list(&found, &bad, guard.as_ref()));
            // none of the person's browsers answered: the interface points them at `/chrome`
            Some(if found.is_empty() { out.with_display(ToolDisplay::NoBrowser) } else { out })
        }
        Action::SelectBrowser(id) => Some(select(id, guard, cwd).await),
        Action::SwitchBrowser => Some(switch(guard, cwd).await),
        _ => None,
    }
}

/// A browser of the person's that went away (closed, or Cancel on Chrome's debugging bar) is dropped here and
/// reported once, so the next action does not quietly start another browser the model did not ask for.
pub(super) async fn lost(guard: &mut Option<AnyBrowser>) -> Option<ToolOutput> {
    match guard.as_ref() {
        Some(b) if b.is_real() && !b.is_alive().await => {}
        _ => return None,
    }
    let b = guard.take()?;
    let name = b.describe();
    let _ = b.close().await;
    Some(ToolOutput::error(format!(
        "browser: the connection to {name} ended (the browser was closed, or the person stopped nexo with Cancel on \
         Chrome's \"started debugging\" bar). Nothing is controlled now. `select_browser` or `switch_browser` asks again; \
         any other action starts a headless browser instead."
    )))
}

/// What `close` says for each kind of browser.
pub(super) fn closed(real: bool) -> &'static str {
    if real {
        "released the person's browser (the tabs nexo opened stay open for them)"
    } else {
        "browser closed"
    }
}

/// How this agent shows in the prompt the person sees: `nexo in <folder>`.
fn agent_name(cwd: &Path) -> String {
    let dir = cwd.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let name = if dir.is_empty() { "nexo".to_string() } else { format!("nexo in {dir}") };
    name.chars().filter(|c| !c.is_control()).take(40).collect()
}

/// The browsers, one per line: `id  what it is`, a star on the one in use.
fn list(found: &[BrowserEntry], bad: &[(String, String)], current: Option<&AnyBrowser>) -> String {
    let mark = |id: &str| if current.is_some_and(|b| b.id() == id) { "* " } else { "  " };
    let mut lines = vec![format!(
        "{}{HEADLESS}  nexo's own Chrome, throwaway profile, no logins (the default: starts on the first page action)",
        mark(HEADLESS)
    )];
    for b in found {
        let busy = if b.in_use.is_empty() { String::new() } else { format!(", in use by {}", b.in_use.join(", ")) };
        lines.push(format!(
            "{}{}  {} on {}: the person's own browser, logged in{busy}",
            mark(&b.id),
            b.id,
            b.name,
            b.os
        ));
    }
    for (id, why) in bad {
        lines.push(format!("  {id}  not answering: {why}"));
    }
    if found.is_empty() && bad.is_empty() {
        lines.push(format!(
            "(no browser with the nexo extension is running. The person types /chrome in nexo (or runs `nexo chrome-setup` in the shell) once; then in the browser \
             on chrome://extensions they turn on Developer mode, pick \"Load unpacked\" and select the folder {})",
            nexo_core::paths::data_dir().join("chrome-extension").display()
        ));
    }
    lines.push(
        "select_browser{id} uses one through the extension's access checks; switch_browser asks every browser at once."
            .into(),
    );
    if !found.is_empty() {
        lines.push("Available now: no /chrome setup needed. Listing did not grant access or open any tabs.".into());
    }
    lines.join("\n")
}

/// Reusing a live connection skips the introduction, not the warning: the person in this session may never
/// have seen it. Headless browsers have no extension.
fn selection(describe: &str, already: bool, running: Option<&str>) -> ToolOutput {
    let text = if already { format!("already using {describe}") } else { joined_text(describe) };
    let Some(running) = running else { return ToolOutput::ok(text) };
    let carried = super::chrome_setup::extension_version();
    match stale_extension(running, &carried) {
        Some(note) => ToolOutput::ok(format!("{text}\n{note}"))
            .with_display(ToolDisplay::OldExtension { running: running.to_string(), carried }),
        None => ToolOutput::ok(text),
    }
}

/// A warning when the browser runs another version of the extension than this nexo carries: reloading it on
/// chrome://extensions only reads the files on disk again, so old files keep the old code (and its bugs).
fn stale_extension(running: &str, carried: &str) -> Option<String> {
    if running == carried || carried.is_empty() {
        return None;
    }
    let running = if running.is_empty() { "an older version".to_string() } else { format!("version {running}") };
    Some(format!(
        "Warning: this browser runs the nexo extension {running}, but this nexo carries {carried}, so its fixes are \
         missing. If needed, press s in nexo's /chrome view to rewrite the extension files, then Reload the \
         extension on chrome://extensions."
    ))
}

fn joined_text(describe: &str) -> String {
    format!(
        "using {describe}\nIt opened a tab of its own in a \"nexo\" group. `tabs` lists only the tabs nexo opened; the \
         person's other tabs are neither visible nor touched. nexo's tabs work in the background; only `tab_switch` \
         brings one to the front, so use it only when the person should see that page. This is their logged-in \
         browser: never type their \
         passwords or payment details, stop and tell them. Cancel on Chrome's \"started debugging\" bar ends this \
         session only (`select_browser` asks again). `close` releases it and leaves the tabs open."
    )
}

/// Puts `new` in use and lets go of the one before it (after the new one is in, so a refusal keeps the old one).
async fn replace(guard: &mut Option<AnyBrowser>, new: AnyBrowser) {
    if let Some(old) = guard.replace(new) {
        let _ = old.close().await;
    }
}

/// Connects, waiting for the person to answer in the browser.
async fn ask(id: Option<&str>, cwd: &Path) -> Result<AnyBrowser, String> {
    match tokio::time::timeout(ASK, AnyBrowser::connect_user(id, &agent_name(cwd))).await {
        Ok(Ok(b)) => Ok(b),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("nobody answered in the browser within two minutes; nothing was controlled".into()),
    }
}

async fn select(id: &str, guard: &mut Option<AnyBrowser>, cwd: &Path) -> ToolOutput {
    if let Some(b) = guard.as_ref().filter(|b| b.id() == id) {
        if b.is_alive().await {
            return selection(&b.describe(), true, b.extension_version());
        }
    }
    if id == HEADLESS {
        return match AnyBrowser::launch(LaunchOptions::default()).await {
            Ok(b) => {
                let text = format!("using {}", b.describe());
                replace(guard, b).await;
                ToolOutput::ok(text)
            }
            Err(e) => ToolOutput::error(format!("browser select_browser: could not start: {e}")),
        };
    }
    match ask(Some(id), cwd).await {
        Ok(b) => {
            let out = selection(&b.describe(), false, b.extension_version());
            replace(guard, b).await;
            out
        }
        Err(e) => ToolOutput::error(format!("browser select_browser: {e}")),
    }
}

async fn switch(guard: &mut Option<AnyBrowser>, cwd: &Path) -> ToolOutput {
    match ask(None, cwd).await {
        Ok(b) => {
            let out = selection(&b.describe(), false, b.extension_version());
            replace(guard, b).await;
            out
        }
        Err(e) => ToolOutput::error(format!("browser switch_browser: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, busy: &[&str]) -> BrowserEntry {
        BrowserEntry {
            id: id.into(),
            name: "Google Chrome".into(),
            os: "Linux".into(),
            version: "1".into(),
            in_use: busy.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn the_list_names_each_browser_and_who_uses_it() {
        let text = list(
            &[entry("chrome-1", &[]), entry("chrome-2", &["nexo in app"])],
            &[("old".into(), "timed out".into())],
            None,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("  headless  nexo's own Chrome"), "{text}");
        assert_eq!(lines[1], "  chrome-1  Google Chrome on Linux: the person's own browser, logged in");
        assert!(lines[2].ends_with("logged in, in use by nexo in app"), "{text}");
        assert_eq!(lines[3], "  old  not answering: timed out");
        assert!(lines[4].starts_with("select_browser{id}"), "{text}");
        assert_eq!(lines[5], "Available now: no /chrome setup needed. Listing did not grant access or open any tabs.");
    }

    #[test]
    fn joining_the_persons_browser_says_what_the_model_must_know() {
        let text = joined_text("your own Chrome");
        for want in [
            "using your own Chrome",
            "lists only the tabs nexo opened",
            "only `tab_switch`",
            "passwords or payment",
            "Cancel",
            "`close`",
        ] {
            assert!(text.contains(want), "{want} missing from {text}");
        }
    }

    #[test]
    fn selecting_an_already_connected_browser_still_warns_the_person() {
        let current = super::super::chrome_setup::extension_version();
        for already in [false, true] {
            let out = selection("Chrome", already, Some("0.3.2"));
            assert_eq!(out.content.starts_with("already using Chrome"), already);
            assert!(out.content.contains("Reload"));
            assert_eq!(out.display, ToolDisplay::OldExtension { running: "0.3.2".into(), carried: current.clone() });
        }
        for running in [None, Some(current.as_str())] {
            let out = selection("Chrome", true, running);
            assert_eq!(out.content, "already using Chrome");
            assert_eq!(out.display, ToolDisplay::Plain);
        }
    }

    #[test]
    fn an_extension_older_than_this_nexo_is_reported() {
        assert_eq!(stale_extension("0.3.2", "0.3.2"), None);
        let note = stale_extension("0.3.1", "0.3.2").unwrap();
        assert!(note.contains("version 0.3.1") && note.contains("carries 0.3.2"), "{note}");
        assert!(note.contains("/chrome") && note.contains("Reload"), "{note}");
        assert!(stale_extension("", "0.3.2").unwrap().contains("an older version"));
        // the version this nexo carries is the one in its manifest
        let m: serde_json::Value = serde_json::from_str(super::super::chrome_setup::EXTENSION_FILES[0].1).unwrap();
        assert_eq!(super::super::chrome_setup::extension_version(), m["version"].as_str().unwrap());
    }

    #[test]
    fn an_empty_list_says_how_to_get_a_browser() {
        let text = list(&[], &[], None);
        assert!(text.contains("/chrome") && text.contains("nexo chrome-setup") && text.contains("headless"), "{text}");
        assert!(!text.contains("Available now"), "{text}");
        for want in ["Developer mode", "Load unpacked", "chrome-extension"] {
            assert!(text.contains(want), "{want} missing from {text}");
        }
    }

    #[test]
    fn the_prompt_name_is_short_and_plain() {
        assert_eq!(agent_name(Path::new("/home/a/my-app")), "nexo in my-app");
        assert_eq!(agent_name(Path::new("/")), "nexo");
        let long = agent_name(Path::new(&format!("/x/{}", "d".repeat(100))));
        assert_eq!(long.chars().count(), 40);
        assert!(!agent_name(Path::new("/x/a\nb")).contains('\n'));
    }

    #[tokio::test]
    async fn nothing_is_lost_when_there_is_no_browser() {
        assert!(lost(&mut None).await.is_none());
    }

    #[test]
    fn closing_says_what_happened_to_the_tabs() {
        assert_eq!(closed(false), "browser closed");
        assert!(closed(true).contains("stay open"));
    }
}

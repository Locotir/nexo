use super::*;

#[test]
fn the_notice_shows_only_when_behind() {
    assert_eq!(notice(0), None);
    assert!(notice(1).unwrap().contains("1 new commit,"));
    assert!(notice(4).unwrap().contains("4 new commits"));
    assert!(notice(4).unwrap().contains("restart nexo"));
}

#[test]
fn a_failed_replacement_on_windows_puts_the_old_program_back() {
    let d = tempfile::tempdir().unwrap();
    let (exe, new) = (d.path().join("nexo.exe"), d.path().join("fresh"));
    std::fs::write(&exe, b"old").unwrap();
    std::fs::write(&new, b"new").unwrap();
    // the last step fails, as when a virus scanner holds the new file
    let refuse_new = |from: &Path, to: &Path| {
        if from.extension().is_some_and(|e| e == "new") {
            Err(std::io::Error::other("held by another program"))
        } else {
            std::fs::rename(from, to)
        }
    };
    assert!(place_with(&new, &exe, true, refuse_new).is_err());
    assert_eq!(std::fs::read(&exe).unwrap(), b"old", "nexo is still there");
    assert!(!exe.with_extension("new").exists(), "no half-placed file is left");
    // and when it works, the new program is in place with the old one beside it
    place_with(&new, &exe, true, |a, b| std::fs::rename(a, b)).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    assert_eq!(std::fs::read(exe.with_extension("old")).unwrap(), b"old");
}

#[test]
fn store_install_requires_a_windowsapps_component() {
    assert!(store_install(Path::new(r"C:\Program Files\WINDOWSApps\nexo_1\nexo.exe")));
    assert!(!store_install(Path::new(r"C:\Program Files\WindowsAppsOld\nexo.exe")));
    assert!(!store_install(Path::new(r"C:\WindowsApps\..\elsewhere\nexo.exe")));
}

#[test]
fn managed_install_recognises_homebrew_scoop_and_winget_paths() {
    assert_eq!(
        managed_install(Path::new("/opt/homebrew/Cellar/nexo/0.3.0/bin/nexo")),
        Some(("Homebrew", "brew upgrade nexo"))
    );
    assert_eq!(managed_install(Path::new("/opt/homebrew/bin/nexo")), Some(("Homebrew", "brew upgrade nexo")));
    assert_eq!(
        managed_install(Path::new(r"C:\Users\alice\scoop\apps\nexo\current\nexo.exe")),
        Some(("Scoop", "scoop update nexo"))
    );
    assert_eq!(
        managed_install(Path::new(r"C:\Users\alice\AppData\Local\Microsoft\WinGet\Packages\Locotir.nexo\nexo.exe")),
        Some(("WinGet", "winget upgrade Locotir.nexo"))
    );
    assert_eq!(managed_install(Path::new("/usr/local/bin/nexo")), None);
}

#[test]
fn store_start_folder_changes_only_inside_its_package_or_system32() {
    let exe = Path::new(r"C:\Program Files\WindowsApps\nexo_1\nexo.exe");
    let root = Some(Path::new(r"C:\Windows"));
    for cwd in
        [r"c:\program files\windowsapps\NEXO_1", r"C:\Program Files\WindowsApps\nexo_1\sub", r"c:\WINDOWS\system32"]
    {
        assert!(store_start_folder(exe, Path::new(cwd), root), "{cwd}");
    }
    for cwd in [
        r"C:\Windows\System32\sub",
        r"C:\Program Files\WindowsApps\other",
        r"C:\work",
        r"C:\Program Files\WindowsApps\nexo_1\..\other",
    ] {
        assert!(!store_start_folder(exe, Path::new(cwd), root), "{cwd}");
    }
    assert!(!store_start_folder(Path::new(r"C:\nexo\nexo.exe"), Path::new(r"C:\Windows\System32"), root));
    assert!(!store_start_folder(exe, Path::new(r"C:\Windows\System32"), None));
}

#[test]
fn a_release_file_is_used_only_when_its_sha256_matches_the_list() {
    let bytes = b"nexo";
    let hex = sha256_hex(bytes);
    assert_eq!(hex.len(), 64);
    let sums =
        format!("{}  nexo-linux-aarch64\n{hex}  nexo-linux-x86_64\n{hex} *nexo-windows-x86_64.exe\n", "0".repeat(64));
    assert_eq!(expected_sum(&sums, "nexo-linux-x86_64"), Some(hex.as_str()));
    assert_eq!(expected_sum(&sums, "nexo-windows-x86_64.exe"), Some(hex.as_str()));
    assert_ne!(expected_sum(&sums, "nexo-linux-aarch64"), Some(hex.as_str()));
    assert_eq!(expected_sum(&sums, "nexo-linux"), None);
}

#[test]
fn a_release_is_read_from_githubs_answer() {
    let v = serde_json::json!({"tag_name": "build-abc1234", "assets": [
        {"name": "SHA256SUMS", "browser_download_url": "https://x/SHA256SUMS"},
        {"name": "nexo-linux-x86_64", "browser_download_url": "https://x/nexo-linux-x86_64"},
        {"name": "broken"},
    ]});
    let r = parse_release(&v).unwrap();
    assert_eq!(r.tag, "build-abc1234");
    assert_eq!(r.files.len(), 2);
    assert!(parse_release(&serde_json::json!({"message": "Not Found"})).is_none());
}

#[test]
fn nexo_in_cargos_folder_or_a_build_folder_goes_through_the_installer() {
    let p = |s: &str| PathBuf::from(s);
    assert!(needs_installer(&p("/home/a/.cargo/bin/nexo")));
    assert!(needs_installer(&p("/src/nexo/target/release/nexo")));
    assert!(needs_installer(&p("/src/nexo/target/debug/nexo")));
    assert!(!needs_installer(&p("/home/a/.local/bin/nexo")));
    assert!(!needs_installer(&p("/usr/local/bin/nexo")));
    assert!(!needs_installer(&p("/opt/release/nexo")));
}

#[test]
fn the_new_build_takes_the_old_ones_place_and_nothing_is_left_beside_it() {
    let d = tempfile::tempdir().unwrap();
    let (new, exe) = (d.path().join("built"), d.path().join("nexo"));
    std::fs::write(&new, "v2").unwrap();
    std::fs::write(&exe, "v1").unwrap();
    place(&new, &exe).unwrap();
    assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
    assert!(!exe.with_extension("new").exists());
}

#[test]
fn only_server_errors_timeouts_and_connection_failures_are_tried_again() {
    assert!(retryable(Some(500), false, false));
    assert!(retryable(Some(504), false, false));
    assert!(retryable(None, true, false));
    assert!(retryable(None, false, true));
    assert!(!retryable(Some(404), false, false));
    assert!(!retryable(Some(403), true, true));
    assert!(!retryable(Some(302), false, false));
    assert!(!retryable(None, false, false));
}

#[test]
fn the_live_line_fits_the_terminal_and_never_shifts() {
    let bar = |cols| live_line(0, "downloading x", "", 2.5, Some((12_500_000, Some(25_000_000))), cols);
    let l = bar(100);
    assert!(l.contains(" 50%") && l.contains("12.5 MB / 25.0 MB") && l.contains("5.0 MB/s"), "{l}");
    assert_eq!(l.matches('█').count(), 12);
    assert_eq!(l.matches('░').count(), 12);
    // narrower terminals lose the bar first, then are cut, and never reach the last column
    assert!(!bar(50).contains('░'));
    for cols in [10, 30, 50, 80, 120] {
        assert!(bar(cols).chars().count() < cols, "{cols}");
    }
    // unknown length: bytes and speed
    let l = live_line(0, "downloading x", "", 1.0, Some((3_000_000, None)), 80);
    assert!(l.contains("3.0 MB") && l.contains("3.0 MB/s") && !l.contains('%'), "{l}");
    // zero length or an instant start must not divide by zero
    assert!(live_line(0, "x", "", 0.0, Some((10, Some(0))), 80).contains("MB/s"));
    assert!(live_line(0, "x", "", 0.0, Some((60, Some(50))), 80).contains("100%"));
    // every spinner frame has the same width and the seconds field has a fixed width
    let widths: Vec<_> = (0..10).map(|f| live_line(f, "x", "", 9.0, None, 80).chars().count()).collect();
    assert!(widths.windows(2).all(|w| w[0] == w[1]));
    assert_eq!(
        live_line(0, "x", "", 9.0, None, 80).chars().count(),
        live_line(0, "x", "", 10.0, None, 80).chars().count()
    );
    assert_eq!(live_line(0, "building", "tokio", 7.0, None, 80), "⠋ building    7 s  tokio");
}

#[test]
fn cargo_lines_name_the_crate_and_the_commit() {
    assert_eq!(compiling("   Compiling tokio v1.54.0"), Some("tokio"));
    assert_eq!(compiling("Compiling nexo-cli v0.1.0 (https://github.com/Locotir/nexo#4b4f255a)"), Some("nexo-cli"));
    assert_eq!(compiling("Downloaded tokio v1.54.0"), None);
    assert_eq!(git_rev("Installing nexo-cli v0.1.0 (https://github.com/Locotir/nexo#4b4f255a1c2d)"), Some("4b4f255"));
    assert_eq!(
        git_rev("Installing nexo-cli v0.1.0 (https://github.com/Locotir/nexo?tag=build-abc1234#4b4f255a1c2d)"),
        Some("4b4f255")
    );
    assert_eq!(git_rev("Updating git repository `https://github.com/Locotir/nexo?tag=build-abc1234`"), None);
    assert_eq!(git_rev("Updating git repository `https://github.com/Locotir/nexo`"), None);
}

#[test]
fn plain_lines_carry_no_escape_codes_and_fancy_ones_do() {
    for kind in [Kind::Step, Kind::Ok, Kind::Warn, Kind::Dim, Kind::Fail] {
        let plain = styled(false, kind, "downloading x");
        assert_eq!(plain, "nexo: downloading x");
        assert!(!plain.contains('\x1b') && !plain.contains('\r'));
        assert!(styled(true, kind, "downloading x").contains('\x1b'));
    }
    assert!(styled(true, Kind::Step, "a").contains("\x1b[36m▸"));
    assert!(styled(true, Kind::Ok, "a").starts_with("\x1b[32m✓"));
    assert!(styled(true, Kind::Fail, "a").starts_with("\x1b[31m✗"));
    assert!(styled(true, Kind::Warn, "a").starts_with("\x1b[33m⚠"));
}

#[test]
fn the_last_line_says_where_nexo_was_and_is_and_leaves_out_what_is_unknown() {
    let v = env!("CARGO_PKG_VERSION");
    assert_eq!(update_text(Some("4b4f255a"), "153ab70ffff"), format!("nexo {v} (153ab70) → 4b4f255. Restart nexo."));
    assert_eq!(update_text(None, "unknown"), format!("nexo {v} → the latest build. Restart nexo."));
    assert_eq!(styled(false, Kind::Final, "x"), "x");
}

#[test]
fn an_error_is_told_with_its_status_and_file_not_the_whole_address() {
    let long = "HTTP status server error (504 Gateway Timeout) for url \
                (https://github.com/Locotir/nexo/releases/download/build-6553da6/SHA256SUMS)";
    assert_eq!(short_error(long), "HTTP 504 Gateway Timeout (SHA256SUMS)");
    let sent = "error sending request for url (https://github.com/x/y/nexo-linux-x86_64?a=b)";
    assert_eq!(short_error(sent), "error sending request (nexo-linux-x86_64)");
    assert_eq!(
        short_error("nexo-linux-x86_64 does not match its SHA-256"),
        "nexo-linux-x86_64 does not match its SHA-256"
    );
}

/// A local web server: each request path gets the raw response registered for it (404 otherwise); every
/// requested path is recorded. `routes` is given the server's own address, for redirects.
struct Mock {
    base: String,
    hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Mock {
    async fn start(routes: impl FnOnce(&str) -> Vec<(String, String)>) -> Mock {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes = routes(&base);
        let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let (routes, seen) = (routes.clone(), seen.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let reply = routes.iter().find(|(p, _)| *p == path).map(|(_, r)| r.clone());
                    seen.lock().unwrap().push(path);
                    let reply = reply.unwrap_or_else(|| reply_with("404 Not Found", &[], ""));
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        Mock { base, hits }
    }

    fn sources(&self) -> Sources {
        Sources { web: self.base.clone(), api: format!("{}/api", self.base) }
    }

    fn api_calls(&self) -> usize {
        self.hits.lock().unwrap().iter().filter(|p| p.starts_with("/api")).count()
    }
}

fn reply_with(status: &str, headers: &[(&str, String)], body: &str) -> String {
    let h: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    format!("HTTP/1.1 {status}\r\n{h}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn redirect(base: &str, tag: &str) -> (String, String) {
    let loc = format!("{base}/releases/tag/{tag}");
    ("/releases/latest".to_string(), reply_with("302 Found", &[("Location", loc)], ""))
}

fn rate_limited(reset: u64) -> String {
    let h = [("x-ratelimit-remaining", "0".to_string()), ("x-ratelimit-reset", reset.to_string())];
    reply_with("403 Forbidden", &h, "{\"message\":\"API rate limit exceeded\"}")
}

#[tokio::test]
async fn the_release_is_found_from_the_web_redirect_with_no_api_call() {
    let m = Mock::start(|b| vec![redirect(b, "build-abc1234")]).await;
    let (c, p) = (client(5).unwrap(), probe(5).unwrap());
    let rel = latest_release(&c, &p, &m.sources(), &["nexo-linux-x86_64", SUMS]).await.unwrap();
    assert_eq!(rel.tag, "build-abc1234");
    let want = format!("{}/releases/download/build-abc1234/SHA256SUMS", m.base);
    assert!(rel.files.contains(&(SUMS.to_string(), want)), "{:?}", rel.files);
    assert_eq!(rel.files.len(), 2);
    assert_eq!(m.api_calls(), 0);
}

#[tokio::test]
async fn when_the_redirect_gives_nothing_the_api_is_the_second_try() {
    let body = r#"{"tag_name":"build-def5678","assets":[{"name":"SHA256SUMS","browser_download_url":"https://x/SHA256SUMS"}]}"#;
    let ok = reply_with("200 OK", &[("Content-Type", "application/json".into())], body);
    let m = Mock::start(|_| vec![("/api/releases/latest".to_string(), ok)]).await;
    let (c, p) = (client(5).unwrap(), probe(5).unwrap());
    let rel = latest_release(&c, &p, &m.sources(), &["nexo-linux-x86_64", SUMS]).await.unwrap();
    assert_eq!(rel.tag, "build-def5678");
    assert_eq!(rel.files, vec![(SUMS.to_string(), format!("{}/releases/download/build-def5678/SHA256SUMS", m.base))]);
    assert_eq!(m.api_calls(), 1);
}

#[tokio::test]
async fn the_api_never_chooses_the_download_host_or_path() {
    let body = r#"{"tag_name":"build-def5678","assets":[{"name":"SHA256SUMS","browser_download_url":"https://evil.example/SHA256SUMS"}]}"#;
    let ok = reply_with("200 OK", &[("Content-Type", "application/json".into())], body);
    let bad = r#"{"tag_name":"..","assets":[{"name":"SHA256SUMS","browser_download_url":"https://x/a"}]}"#;
    let bad = reply_with("200 OK", &[("Content-Type", "application/json".into())], bad);
    let m = Mock::start(|_| vec![("/api/releases/latest".to_string(), ok)]).await;
    let (c, p) = (client(5).unwrap(), probe(5).unwrap());
    let rel = latest_release(&c, &p, &m.sources(), &[SUMS]).await.unwrap();
    assert!(rel.files.iter().all(|(_, u)| u.starts_with(&m.base)), "{:?}", rel.files);
    let m = Mock::start(|_| vec![("/api/releases/latest".to_string(), bad)]).await;
    assert!(latest_release(&c, &p, &m.sources(), &[SUMS]).await.is_err());
}

#[tokio::test]
async fn a_used_up_hourly_limit_is_named_with_the_minutes_left() {
    let reset = nexo_core::auth::now() + 590;
    let m = Mock::start(|_| vec![("/api/releases/latest".to_string(), rate_limited(reset))]).await;
    let (c, p) = (client(5).unwrap(), probe(5).unwrap());
    let e = latest_release(&c, &p, &m.sources(), &[SUMS]).await.err().unwrap();
    assert_eq!(e, "GitHub's hourly limit for this network is used up; it resets in 10 min");
    // a 403 that is not the limit keeps the plain reason
    let plain = Mock::start(|_| vec![("/api/releases/latest".to_string(), reply_with("403 Forbidden", &[], ""))]).await;
    let e = latest_release(&c, &p, &plain.sources(), &[SUMS]).await.err().unwrap();
    assert_eq!(e, NO_RELEASE);
}

#[tokio::test]
async fn a_release_tag_equal_to_the_running_commit_is_up_to_date_without_the_api() {
    let m = Mock::start(|b| vec![redirect(b, "build-abc1234")]).await;
    assert_eq!(status("abc1234deadbeefabc1234deadbeefabc1234dea", &m.sources()).await, Some(None));
    assert_eq!(m.api_calls(), 0);
}

#[tokio::test]
async fn a_release_with_an_unavailable_comparison_is_not_reported_as_newer() {
    let m = Mock::start(|b| {
        vec![redirect(b, "build-def5678"), ("/api/compare/abc1234...build-def5678".into(), rate_limited(0))]
    })
    .await;
    let got = status("abc1234", &m.sources()).await;
    assert_eq!(got, None);
    // A positive comparison still reports the release.
    let ok = reply_with("200 OK", &[], r#"{"ahead_by":3}"#);
    let m =
        Mock::start(|b| vec![redirect(b, "build-def5678"), ("/api/compare/abc1234...build-def5678".into(), ok)]).await;
    let got = status("abc1234", &m.sources()).await;
    assert_eq!(got, Some(Some(Newer { tag: "build-def5678".into(), count: Some(3) })));
}

fn route(tag: &str, file: &str, reply: String) -> (String, String) {
    (format!("/releases/download/{tag}/{file}"), reply)
}

/// A release with `bin` as the file `nexo-test` and a SHA-256 list that is right for it.
fn release(bin_reply: impl Fn(&str) -> String, bin: &str) -> impl FnOnce(&str) -> Vec<(String, String)> {
    let sums = format!("{}  nexo-test\n", sha256_hex(bin.as_bytes()));
    let bin_reply = bin_reply(bin);
    move |b| {
        vec![
            redirect(b, "build-t1"),
            route("build-t1", SUMS, reply_with("200 OK", &[], &sums)),
            route("build-t1", "nexo-test", bin_reply),
        ]
    }
}

const SMALL: Caps = Caps { file: 1000, sums: 1000 };

fn left_in(d: &Path) -> usize {
    std::fs::read_dir(d).unwrap().count()
}

#[tokio::test]
async fn a_normal_download_is_verified_and_kept_in_a_private_folder() {
    let m = Mock::start(release(|b| reply_with("200 OK", &[], b), "binary")).await;
    let stage = private_stage().unwrap();
    let (file, tag) = download(&Ui::new(false), &m.sources(), "nexo-test", stage.path(), SMALL).await.unwrap();
    assert_eq!(tag, "build-t1");
    assert_eq!(std::fs::read(&file).unwrap(), b"binary");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(stage.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}

#[tokio::test]
async fn a_file_over_the_cap_is_refused_and_leaves_nothing() {
    let big = "x".repeat(2000);
    let m = Mock::start(release(|b| reply_with("200 OK", &[], b), &big)).await;
    let stage = private_stage().unwrap();
    let e = download(&Ui::new(false), &m.sources(), "nexo-test", stage.path(), SMALL).await.unwrap_err();
    assert!(e.contains("nexo-test is larger than") && !e.contains('\n'), "{e}");
    assert_eq!(left_in(stage.path()), 0);
}

#[tokio::test]
async fn the_cap_holds_with_no_length_or_a_false_one() {
    let big = "x".repeat(5000);
    let none = |b: &str| format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{b}");
    let lie = |b: &str| format!("HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n{b}");
    for reply in [&none as &dyn Fn(&str) -> String, &lie] {
        let m = Mock::start(release(|b| reply(b), &big)).await;
        let stage = private_stage().unwrap();
        let r = download(&Ui::new(false), &m.sources(), "nexo-test", stage.path(), SMALL).await;
        assert!(r.is_err(), "{r:?}");
        assert_eq!(left_in(stage.path()), 0);
    }
}

#[tokio::test]
async fn a_checksum_list_over_its_cap_is_refused() {
    let m = Mock::start(|b| {
        vec![redirect(b, "build-t1"), route("build-t1", SUMS, reply_with("200 OK", &[], &"y".repeat(3000)))]
    })
    .await;
    let stage = private_stage().unwrap();
    let e = download(&Ui::new(false), &m.sources(), "nexo-test", stage.path(), SMALL).await.unwrap_err();
    assert!(e.starts_with("SHA256SUMS is larger than"), "{e}");
}

#[test]
fn the_work_folder_name_is_different_each_run() {
    let (a, b) = (private_stage().unwrap(), private_stage().unwrap());
    assert_ne!(a.path(), b.path());
    let name = a.path().file_name().unwrap().to_string_lossy().into_owned();
    assert_ne!(name, format!("nexo-build-{}", std::process::id()));
}

#[test]
fn tags_and_limits_are_read_strictly() {
    assert_eq!(tag_of("https://github.com/Locotir/nexo/releases/tag/build-abc1234"), Some("build-abc1234".into()));
    assert_eq!(tag_of("/Locotir/nexo/releases/tag/v1.2?x=1"), Some("v1.2".into()));
    assert_eq!(tag_of("https://github.com/Locotir/nexo/releases"), None);
    assert_eq!(tag_of("https://github.com/Locotir/nexo/releases/tag/.."), None);
    assert_eq!(tag_of("/Locotir/nexo/releases/tag/."), None);
    assert_eq!(tag_of("https://github.com/x/releases/tag/a%2F..%2Fb"), None);
    assert!(tag_is_commit("build-abc1234", "abc1234ffff") && !tag_is_commit("build-abc1234", "abc1235ffff"));
    assert!(!tag_is_commit("v1", "v1") && !tag_is_commit("build-abc", "abc"));
    assert_eq!(
        limit_text(429, Some("0"), Some("1060"), 1000).unwrap(),
        "GitHub's hourly limit for this network is used up; it resets in 1 min"
    );
    assert_eq!(
        limit_text(403, Some("0"), Some("1000"), 1000).unwrap(),
        "GitHub's hourly limit for this network is used up; it resets in 1 min"
    );
    assert!(limit_text(403, Some("12"), Some("1"), 0).is_none() && limit_text(404, Some("0"), None, 0).is_none());
    assert!(limit_text(403, Some("0"), None, 0).unwrap().ends_with("try again later"));
}

/// The six names a release can hold, as the release workflow, the installers and `nexo update` must all spell them.
const RELEASE_NAMES: [&str; 6] = [
    "nexo-linux-x86_64",
    "nexo-linux-aarch64",
    "nexo-macos-x86_64",
    "nexo-macos-aarch64",
    "nexo-windows-x86_64.exe",
    "nexo-windows-aarch64.exe",
];

/// A file of the repository outside `nexo/`, or `None` when this checkout holds only `nexo/` (the macOS test VM does).
fn repo_file(rel: &str) -> Option<String> {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(rel)).ok()
}

#[test]
fn the_release_file_for_this_system_is_one_of_the_published_names() {
    let Some(asset) = ASSET else { return };
    assert!(RELEASE_NAMES.contains(&asset), "{asset}");
    if cfg!(target_os = "macos") {
        assert!(asset.starts_with("nexo-macos-"), "{asset}");
    }
}

#[test]
fn the_release_workflow_the_installers_and_the_updater_agree_on_the_file_names() {
    let Some(release) = repo_file(".github/workflows/release.yml") else { return };
    let mut built: Vec<&str> =
        release.split("asset: ").skip(1).filter_map(|r| r.split([' ', ',', '}']).next()).collect();
    built.sort_unstable();
    let mut want = RELEASE_NAMES.to_vec();
    want.sort_unstable();
    assert_eq!(built, want, "release.yml builds exactly the names the code can ask for");
    if let Some(asset) = ASSET {
        assert!(release.contains(&format!("asset: {asset} ")), "release.yml builds {asset}");
    }
    let sh = repo_file("install.sh").expect("install.sh sits beside nexo/");
    for name in RELEASE_NAMES.iter().filter(|n| !n.ends_with(".exe")) {
        assert!(sh.contains(&format!("={name} ;;")), "install.sh picks {name}");
    }
    let ps = repo_file("install.ps1").expect("install.ps1 sits beside nexo/");
    assert!(ps.contains("nexo-windows-$(Get-NexoArch).exe"), "install.ps1 builds the Windows names from the processor");
    let action = repo_file(".github/nexo-action/install.sh").expect("the action sits beside nexo/");
    assert!(action.contains("os=macos") && action.contains("nexo-$os-$arch"), "the action builds the macOS names");
    let install = repo_file(".github/workflows/install.yml").expect("install.yml sits beside nexo/");
    for name in RELEASE_NAMES.iter().filter(|n| !n.ends_with(".exe") && !n.contains("windows")) {
        assert!(install.contains(&format!("asset: {name} ")), "install.yml checks {name}");
    }
}

#[cfg(unix)]
#[test]
fn replacing_nexo_gives_it_a_new_file_and_never_rewrites_the_old_one_in_place() {
    use std::os::unix::fs::MetadataExt;
    let d = tempfile::tempdir().unwrap();
    let (exe, new) = (d.path().join("nexo"), d.path().join("fresh"));
    std::fs::write(&exe, b"old").unwrap();
    std::fs::write(&new, b"new").unwrap();
    let before = std::fs::metadata(&exe).unwrap().ino();
    // a running program keeps its old file; on an Apple silicon Mac a file rewritten in place is killed at launch
    let held = std::fs::File::open(&exe).unwrap();
    place(&new, &exe).unwrap();
    assert_ne!(std::fs::metadata(&exe).unwrap().ino(), before, "a new file, not the old one rewritten");
    assert_eq!(std::fs::read(&exe).unwrap(), std::fs::read(&new).unwrap());
    assert_eq!(std::io::read_to_string(held).unwrap(), "old", "what was running still reads the old bytes");
}

#[test]
fn macos_lines_of_the_sums_list_are_found_by_their_exact_names() {
    let hex = sha256_hex(b"x");
    let sums = format!("{hex}  nexo-macos-aarch64\n{}  nexo-macos-x86_64\n", "1".repeat(64));
    assert_eq!(expected_sum(&sums, "nexo-macos-aarch64"), Some(hex.as_str()));
    assert_ne!(expected_sum(&sums, "nexo-macos-x86_64"), Some(hex.as_str()));
    assert_eq!(expected_sum(&sums, "nexo-macos"), None);
}

#[test]
fn the_source_build_is_pinned_to_the_reported_release_tag() {
    let pinned = install_args(Some("build-abc1234"));
    assert!(pinned.contains(&"--tag=build-abc1234".to_string()));
    assert_eq!(pinned.last().map(String::as_str), Some("--root"));
    assert!(pinned.contains(&"--locked".to_string()));
}

#[test]
fn the_source_build_is_not_pinned_without_a_tag_or_with_an_odd_one() {
    for tag in [None, Some(""), Some("a/b"), Some(".."), Some("x y")] {
        assert!(!install_args(tag).iter().any(|a| a.starts_with("--tag")), "{tag:?}");
    }
}

#[tokio::test]
async fn an_unpublished_main_is_not_reported_as_a_release() {
    let m =
        Mock::start(|_| vec![("/api/compare/abc1234...main".into(), reply_with("200 OK", &[], r#"{"ahead_by":3}"#))])
            .await;
    assert_eq!(status("abc1234", &m.sources()).await, None);
    assert_eq!(m.api_calls(), 1, "only the release lookup is justified");
}

#[tokio::test]
async fn an_api_release_equal_to_the_running_commit_needs_no_comparison() {
    let m = Mock::start(|_| {
        vec![("/api/releases/latest".into(), reply_with("200 OK", &[], r#"{"tag_name":"build-abc1234","assets":[]}"#))]
    })
    .await;
    assert_eq!(status("abc1234deadbeef", &m.sources()).await, Some(None));
    assert_eq!(m.api_calls(), 1);
}

#[tokio::test]
async fn an_api_release_with_an_unavailable_comparison_is_not_reported_as_newer() {
    for response in [rate_limited(0), reply_with("404 Not Found", &[], "")] {
        let m = Mock::start(|_| {
            vec![
                (
                    "/api/releases/latest".into(),
                    reply_with("200 OK", &[], r#"{"tag_name":"build-def5678","assets":[]}"#),
                ),
                ("/api/compare/abc1234...build-def5678".into(), response),
            ]
        })
        .await;
        assert_eq!(status("abc1234", &m.sources()).await, None);
        assert_eq!(m.api_calls(), 2, "do not substitute unrelated commits on main");
    }
}

#[tokio::test]
async fn an_api_release_uses_its_own_comparison_count() {
    for count in [0, 3] {
        let m = Mock::start(|_| {
            vec![
                (
                    "/api/releases/latest".into(),
                    reply_with("200 OK", &[], r#"{"tag_name":"build-def5678","assets":[]}"#),
                ),
                (
                    "/api/compare/abc1234...build-def5678".into(),
                    reply_with("200 OK", &[], &format!(r#"{{"ahead_by":{count}}}"#)),
                ),
            ]
        })
        .await;
        let expected = (count > 0).then(|| Newer { tag: "build-def5678".into(), count: Some(count) });
        assert_eq!(status("abc1234", &m.sources()).await, Some(expected));
        assert_eq!(m.api_calls(), 2);
    }
}

#[test]
fn commit_subjects_fall_in_groups_by_their_first_word() {
    let cases = [
        ("Fix the frame drop on resize", Group::Fixes),
        ("Keep an open project board in step with the store", Group::Fixes),
        ("Stop the spinner from flickering", Group::Fixes),
        ("fix(tui): wrap long lines", Group::Fixes),
        ("Add an OSC 52 fallback", Group::New),
        ("Let repeated Enters force a queued request", Group::New),
        ("feat: /worktree command", Group::New),
        ("Warm the syntax highlighter off the interface thread", Group::Faster),
        ("Draw the first frame 40 ms sooner", Group::Faster),
        ("perf: cache the model list", Group::Faster),
        ("docs: light social card", Group::Skip),
        ("ci: start the long tests first", Group::Skip),
        ("Split the large nexo-race modules into submodules", Group::Skip),
        ("Refactor the pager", Group::Skip),
        ("Give the scheduled hook test room on a loaded machine", Group::Skip),
        ("Debugger: add a watch command", Group::New),
        ("Ask the terminal about the kitty keyboard", Group::Other),
    ];
    for (s, g) in cases {
        assert_eq!(classify(s), g, "{s}");
    }
}

#[test]
fn the_summary_lists_groups_in_order_skips_empty_ones_and_counts_the_rest() {
    let s: Vec<String> = ["Fix a", "docs: b", "Add c", "Ask d", "Fix e"].iter().map(|s| s.to_string()).collect();
    let out = render(Some("nexo a → b"), &s, 5, "U", false);
    assert_eq!(out, "nexo a → b\nFixes (2)\n - Fix a\n - Fix e\nNew (1)\n - Add c\n…and 2 more: U");
    assert!(!out.contains("Faster"), "an empty group is left out");
    // everything listed: only the address
    assert_eq!(render(None, &["Fix a".to_string()], 1, "U", false), "Fixes (1)\n - Fix a\nU");
}

#[test]
fn a_long_update_is_cut_to_a_screen() {
    let mut s: Vec<String> = (0..20).map(|i| format!("Fix bug {i}")).collect();
    s.extend((0..20).map(|i| format!("Add thing {i}")));
    s.extend((0..20).map(|i| format!("Cache thing {i}")));
    s.push(format!("Fix {}", "word ".repeat(40)));
    let out = render(Some("h"), &s, 300, "U", false);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines.len() <= 15, "{out}");
    assert_eq!(lines.iter().filter(|l| l.starts_with(" - ")).count(), 10);
    assert_eq!(lines[1], "Fixes (21)");
    assert!(lines.iter().all(|l| l.chars().count() <= 100), "{out}");
    assert_eq!(*lines.last().unwrap(), "…and 290 more: U");
}

#[tokio::test]
async fn without_an_answer_the_summary_is_just_the_address() {
    // a 404 from the API
    let m = Mock::start(|_| vec![]).await;
    let out = summary(&m.sources(), "abc1234", "build-def5678", None, false).await;
    assert_eq!(out, format!("{}/compare/abc1234...build-def5678", m.base));
    // a server that never answers: given up on within the bound
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", silent.local_addr().unwrap());
    let src = Sources { web: base.clone(), api: format!("{base}/api") };
    let t = Instant::now();
    let out = summary(&src, "a", "b", Some("h"), false).await;
    assert!(t.elapsed() < LOOKUP + Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(out, format!("h\n{base}/compare/a...b"));
    drop(silent);
}

#[tokio::test]
async fn a_compare_answer_becomes_the_grouped_list() {
    let body = r#"{"total_commits":3,"commits":[{"commit":{"message":"Fix one\n\nbody"}},{"commit":{"message":"Add two"}},{"commit":{"message":"docs: three"}}]}"#;
    let ok = reply_with("200 OK", &[("Content-Type", "application/json".into())], body);
    let m = Mock::start(|_| vec![("/api/compare/old1234...new5678".into(), ok)]).await;
    let out = summary(&m.sources(), "old1234", "new5678", None, false).await;
    let want = "Fixes (1)\n - Fix one\nNew (1)\n - Add two\n…and 1 more: ";
    assert_eq!(out, format!("{want}{}/compare/old1234...new5678", m.base));
}

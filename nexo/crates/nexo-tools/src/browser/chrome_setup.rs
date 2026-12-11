//! The way into the person's own Chrome, Chromium, Edge or Brave: the native-messaging manifest that lets the
//! extension start nexo as its host (`nexo chrome-extension://<id>/`), the extension's files where the browser
//! can load them, and the relay token. `nexo chrome-setup` and `/chrome` both call [`setup`]; `/chrome` also
//! asks [`inspect`] what is already in place. Everything the person's account is read from sits in [`Places`],
//! so a test can point it at a temporary folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use nexo_core::agent::{ChromeFiles, ChromeHostInfo, ChromeHostState, ChromeInfo, ChromeRunning};
use serde_json::json;

/// The name the extension passes to `connectNative` (see `background.js`).
pub const HOST_NAME: &str = "dev.nexo.browser";
/// The id Chrome derives from the `key` in the extension's manifest: it is the same on every machine.
pub const EXTENSION_ID: &str = "lollgkhihanglklkkahimoikiegabdon";

/// The extension's files: name and text, as this nexo carries them.
pub const EXTENSION_FILES: [(&str, &str); 4] = [
    ("manifest.json", include_str!("../../assets/chrome-extension/manifest.json")),
    ("background.js", include_str!("../../assets/chrome-extension/background.js")),
    ("options.html", include_str!("../../assets/chrome-extension/options.html")),
    ("options.js", include_str!("../../assets/chrome-extension/options.js")),
];

/// A browser that reads native-messaging manifests. An empty folder name means the browser has no build for that
/// system (Arc is macOS only, the Canary channels have no Linux build) or nexo does not set it up there.
#[allow(dead_code)] // each system reads the fields of its own
pub struct Browser {
    pub name: &'static str,
    /// Programs looked up along `PATH` to see if it is installed, and to open it.
    bins: &'static [&'static str],
    /// Its application bundle's name under `/Applications` (macOS).
    app: &'static str,
    /// Its folder under `~/.config` (Linux).
    linux: &'static str,
    /// Its folder under `~/Library/Application Support` (macOS).
    mac: &'static str,
    /// Its key under `HKCU` (Windows).
    win: &'static str,
}

impl Browser {
    /// Whether this browser exists on the system nexo runs on.
    fn exists_here(&self) -> bool {
        let folder = if cfg!(windows) {
            self.win
        } else if cfg!(target_os = "macos") {
            self.mac
        } else {
            self.linux
        };
        !folder.is_empty()
    }
}

/// In order of preference: the four stable browsers first, then Arc and the pre-release channels. The Windows
/// registry keys of the pre-release channels are not verified, so they are left out there.
pub const BROWSERS: [Browser; 11] = [
    Browser {
        name: "Google Chrome",
        bins: &["google-chrome-stable", "google-chrome"],
        app: "Google Chrome",
        linux: "google-chrome",
        mac: "Google/Chrome",
        win: r"Software\Google\Chrome",
    },
    Browser {
        name: "Chromium",
        bins: &["chromium", "chromium-browser"],
        app: "Chromium",
        linux: "chromium",
        mac: "Chromium",
        win: r"Software\Chromium",
    },
    Browser {
        name: "Microsoft Edge",
        bins: &["microsoft-edge-stable", "microsoft-edge"],
        app: "Microsoft Edge",
        linux: "microsoft-edge",
        mac: "Microsoft Edge",
        win: r"Software\Microsoft\Edge",
    },
    Browser {
        name: "Brave",
        bins: &["brave-browser", "brave"],
        app: "Brave Browser",
        linux: "BraveSoftware/Brave-Browser",
        mac: "BraveSoftware/Brave-Browser",
        win: r"Software\BraveSoftware\Brave-Browser",
    },
    Browser { name: "Arc", bins: &[], app: "Arc", linux: "", mac: "Arc/User Data", win: "" },
    Browser {
        name: "Google Chrome Beta",
        bins: &["google-chrome-beta"],
        app: "Google Chrome Beta",
        linux: "google-chrome-beta",
        mac: "Google/Chrome Beta",
        win: "",
    },
    Browser {
        name: "Google Chrome Dev",
        bins: &["google-chrome-unstable"],
        app: "Google Chrome Dev",
        linux: "google-chrome-unstable",
        mac: "Google/Chrome Dev",
        win: "",
    },
    Browser {
        name: "Google Chrome Canary",
        bins: &[],
        app: "Google Chrome Canary",
        linux: "",
        mac: "Google/Chrome Canary",
        win: "",
    },
    Browser {
        name: "Microsoft Edge Beta",
        bins: &["microsoft-edge-beta"],
        app: "Microsoft Edge Beta",
        linux: "microsoft-edge-beta",
        mac: "Microsoft Edge Beta",
        win: "",
    },
    Browser {
        name: "Microsoft Edge Dev",
        bins: &["microsoft-edge-dev"],
        app: "Microsoft Edge Dev",
        linux: "microsoft-edge-dev",
        mac: "Microsoft Edge Dev",
        win: "",
    },
    Browser {
        name: "Microsoft Edge Canary",
        bins: &[],
        app: "Microsoft Edge Canary",
        linux: "",
        mac: "Microsoft Edge Canary",
        win: "",
    },
];

/// Where everything lives for one account.
#[derive(Debug, Clone)]
pub struct Places {
    /// The folder the browsers' profile folders are under (`~/.config`, `~/Library/Application Support`).
    #[cfg_attr(windows, allow(dead_code))]
    pub config_dir: Option<PathBuf>,
    /// Windows: the one folder the manifest is written to (the registry entries point at it).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub manifest_dir: PathBuf,
    /// Where the extension's files go: the folder the person picks in "Load unpacked".
    pub extension_dir: PathBuf,
    /// The nexo program the browser will start as the host.
    pub host: PathBuf,
    /// The relay's folders, where the token is made.
    pub relay: nexo_relay::Dirs,
    /// Windows: write the registry entries too (off in tests).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub registry: bool,
}

/// The version in the manifest of the extension this nexo carries.
pub fn extension_version() -> String {
    serde_json::from_str::<serde_json::Value>(EXTENSION_FILES[0].1)
        .ok()
        .and_then(|m| m.get("version").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default()
}

/// The folder the extension's files are written to.
pub fn extension_dir() -> PathBuf {
    nexo_core::paths::data_dir().join("chrome-extension")
}

impl Places {
    /// This account's own places, with the running nexo as the host.
    pub fn user() -> Result<Places, String> {
        let host = std::env::current_exe().map_err(|e| format!("could not find the nexo program: {e}"))?;
        Ok(Places {
            config_dir: dirs::config_dir(),
            manifest_dir: nexo_core::paths::data_dir().join("chrome-host"),
            extension_dir: extension_dir(),
            host,
            relay: nexo_relay::Dirs::for_user(),
            registry: true,
        })
    }
}

/// What [`setup`] did.
#[derive(Debug, Clone)]
pub struct Setup {
    /// The browsers set up.
    pub browsers: Vec<&'static str>,
    pub host: PathBuf,
    pub extension_dir: PathBuf,
    /// The first of those browsers that was found on `PATH` (on macOS its `.app` folder): it can be opened on
    /// `chrome://extensions`.
    pub opener: Option<PathBuf>,
    /// What the person should know that setup could not fix by itself.
    pub notes: Vec<String>,
}

/// The text of the native-messaging manifest for a host at `host`: the nexo program itself, which runs as the host
/// when the browser starts it with the extension's origin as its argument.
pub fn manifest_json(host: &Path) -> String {
    let m = json!({
        "name": HOST_NAME,
        "description": "nexo browser host",
        "path": host.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    serde_json::to_string_pretty(&m).unwrap_or_default() + "\n"
}

/// Where `b` reads native-messaging manifests from, given the folder its profile folder lives under.
#[cfg(not(windows))]
fn manifest_dir(b: &Browser, base: &Path) -> PathBuf {
    let sub = if cfg!(target_os = "macos") { b.mac } else { b.linux };
    base.join(sub).join("NativeMessagingHosts")
}

/// The application bundle of `b` in the first of `roots` that has it (macOS: `/Applications`, `~/Applications`).
fn find_app(b: &Browser, roots: &[PathBuf]) -> Option<PathBuf> {
    if b.app.is_empty() {
        return None;
    }
    roots.iter().map(|r| r.join(format!("{}.app", b.app))).find(|p| p.is_dir())
}

/// Where macOS keeps applications for this account.
fn app_roots() -> Vec<PathBuf> {
    std::iter::once(PathBuf::from("/Applications")).chain(dirs::home_dir().map(|h| h.join("Applications"))).collect()
}

/// A program of `b` found along `PATH`, or on macOS its application bundle (the browsers there are not on `PATH`).
fn find_bin(b: &Browser) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        if let Some(app) = find_app(b, &app_roots()) {
            return Some(app);
        }
    }
    let path = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    b.bins.iter().find_map(|name| {
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        dirs.iter().map(|d| d.join(&file)).find(|p| p.is_file())
    })
}

/// The browsers to set up: those `present` says are on this machine, else Chrome alone.
pub fn choose(present: impl Fn(&Browser) -> bool) -> Vec<&'static Browser> {
    let found: Vec<&Browser> = BROWSERS.iter().filter(|b| b.exists_here() && present(b)).collect();
    if found.is_empty() {
        vec![&BROWSERS[0]]
    } else {
        found
    }
}

/// Whether `b` is installed: a program on `PATH` or a profile folder of its own.
#[cfg(not(windows))]
fn installed(b: &Browser, p: &Places) -> bool {
    let profile = p.config_dir.as_deref().map(|c| manifest_dir(b, c).parent().is_some_and(Path::is_dir));
    find_bin(b).is_some() || profile.unwrap_or(false)
}

/// Whether `b` has run on this account: its key under `HKCU` exists.
#[cfg(windows)]
fn installed(b: &Browser, _p: &Places) -> bool {
    Command::new("reg")
        .args(["query", &format!(r"HKCU\{}", b.win)])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
        || find_bin(b).is_some()
}

/// The browsers on this machine, or Chrome alone when there is none.
pub fn present(p: &Places) -> Vec<&'static Browser> {
    choose(|b| installed(b, p))
}

/// The file `b`'s manifest is (or will be) in.
#[cfg(not(windows))]
fn manifest_file(b: &Browser, p: &Places) -> Option<PathBuf> {
    Some(manifest_dir(b, p.config_dir.as_deref()?).join(format!("{HOST_NAME}.json")))
}

/// On Windows the manifest can live anywhere: the registry entry of the browser names it.
#[cfg(windows)]
fn manifest_file(b: &Browser, _p: &Places) -> Option<PathBuf> {
    let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.win);
    let out = Command::new("reg").args(["query", &key, "/ve"]).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    registry_value(&String::from_utf8_lossy(&out.stdout)).map(PathBuf::from)
}

/// The data of the `(Default)` value in the output of `reg query ... /ve`.
#[cfg_attr(not(windows), allow(dead_code))]
fn registry_value(out: &str) -> Option<String> {
    out.lines().find_map(|l| {
        let (_, data) = l.split_once("REG_SZ")?;
        let data = data.trim();
        (!data.is_empty()).then(|| data.to_string())
    })
}

/// Writes `host`'s manifest into each folder. Returns the first file written.
#[cfg(not(windows))]
fn write_manifests(browsers: &[&Browser], p: &Places) -> Result<PathBuf, String> {
    let Some(base) = p.config_dir.as_deref() else { return Err("this account has no configuration folder".into()) };
    let dirs: Vec<PathBuf> = browsers.iter().map(|b| manifest_dir(b, base)).collect();
    write_manifest_files(&dirs, &p.host).map(|mut w| w.remove(0))
}

#[cfg(windows)]
fn write_manifests(_browsers: &[&Browser], p: &Places) -> Result<PathBuf, String> {
    write_manifest_files(std::slice::from_ref(&p.manifest_dir), &p.host).map(|mut w| w.remove(0))
}

fn write_manifest_files(dirs: &[PathBuf], host: &Path) -> Result<Vec<PathBuf>, String> {
    let text = manifest_json(host);
    let mut written = Vec::new();
    for dir in dirs {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        let file = dir.join(format!("{HOST_NAME}.json"));
        std::fs::write(&file, &text).map_err(|e| format!("could not write {}: {e}", file.display()))?;
        written.push(file);
    }
    Ok(written)
}

/// Windows only: `HKCU\<browser>\NativeMessagingHosts\<name>` holds the manifest's path.
#[cfg(windows)]
fn register(browsers: &[&Browser], manifest: &Path) -> Result<(), String> {
    for b in browsers {
        let key = format!(r"HKCU\{}\NativeMessagingHosts\{HOST_NAME}", b.win);
        let status = Command::new("reg")
            .args(["add", &key, "/ve", "/t", "REG_SZ", "/d"])
            .arg(manifest)
            .arg("/f")
            .stdout(Stdio::null())
            .status()
            .map_err(|e| format!("could not run `reg`: {e}"))?;
        if !status.success() {
            return Err(format!("`reg add {key}` failed"));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn register(_browsers: &[&Browser], _manifest: &Path) -> Result<(), String> {
    Ok(())
}

/// Puts the extension's files in `dir`, replacing the ones nexo wrote before.
pub fn write_extension(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    for (name, text) in EXTENSION_FILES {
        std::fs::write(dir.join(name), text)
            .map_err(|e| format!("could not write {name} in {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Brings the extension's files in `dir` up to this nexo's, but only where the person loaded them before (the
/// folder exists). `Ok(true)`: files were rewritten.
pub fn refresh_extension(dir: &Path) -> Result<bool, String> {
    if !dir.is_dir() || extension_files(dir) == ChromeFiles::Current {
        return Ok(false);
    }
    write_extension(dir).map(|()| true)
}

/// Writes the manifest for each browser found (and, on Windows, registers it), makes the relay token and puts the
/// extension's files in place. It does not open the browser (see [`open_extensions`]).
pub fn setup(p: &Places) -> Result<Setup, String> {
    let browsers = present(p);
    let first = write_manifests(&browsers, p)?;
    if p.registry {
        register(&browsers, &first)?;
    }
    // The agents and the host share a random token in a file only this user can read: make it now so the first
    // connection finds it.
    nexo_relay::token::load_or_create(&p.relay).map_err(|e| format!("could not create the nexo browser token: {e}"))?;
    write_extension(&p.extension_dir)?;
    Ok(Setup {
        browsers: browsers.iter().map(|b| b.name).collect(),
        host: p.host.clone(),
        extension_dir: p.extension_dir.clone(),
        opener: browsers.iter().find_map(|b| find_bin(b)),
        notes: quarantine_note(&p.host).into_iter().collect(),
    })
}

/// The command that opens `bin` on the extensions page: an application bundle (macOS) goes through `open -a`,
/// since the program inside it is not meant to be started by hand.
fn opener_command(bin: &Path) -> Command {
    if bin.extension().is_some_and(|e| e == "app") {
        let mut c = Command::new("open");
        c.arg("-a").arg(bin).arg("chrome://extensions");
        c
    } else {
        let mut c = Command::new(bin);
        c.arg("chrome://extensions");
        c
    }
}

/// macOS: a program downloaded with a browser carries the quarantine mark, and the browser may then refuse to
/// start it as the native host. The note names the exact command that lifts it; nexo does not run it silently.
fn quarantine_note(host: &Path) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let marked = Command::new("xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(host)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    marked.then(|| quarantine_text(host))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn quarantine_text(host: &Path) -> String {
    format!(
        "macOS marked {} as downloaded, so the browser may refuse to start it. If the extension says the host \
         exited, run: xattr -d com.apple.quarantine \"{}\"",
        host.display(),
        host.display()
    )
}

/// How to reach the extension's folder in a macOS file dialog, which hides folders that start with a dot.
pub const MAC_FOLDER_HINT: &str =
    "In the file dialog press Cmd+Shift+G and paste the folder's path (the dialog hides folders that start with a dot).";

/// macOS: puts `dir` on the clipboard, best effort. Returns whether it worked; false on every other system.
pub fn copy_folder_on_mac(dir: &Path) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    use std::io::Write;
    let spawned = Command::new("pbcopy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = spawned else { return false };
    let wrote = child.stdin.take().is_some_and(|mut i| i.write_all(dir.to_string_lossy().as_bytes()).is_ok());
    wrote && child.wait().is_ok_and(|s| s.success())
}

/// Opens the browser on `chrome://extensions`. `Ok(false)`: no browser program was found to open.
pub fn open_extensions(s: &Setup) -> Result<bool, String> {
    let Some(bin) = &s.opener else { return Ok(false) };
    opener_command(bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", bin.display()))?;
    Ok(true)
}

/// Whether the extension's files in `dir` are the ones this nexo carries.
pub fn extension_files(dir: &Path) -> ChromeFiles {
    let found: Vec<Option<String>> =
        EXTENSION_FILES.iter().map(|(name, _)| std::fs::read_to_string(dir.join(name)).ok()).collect();
    if found.iter().all(Option::is_none) {
        ChromeFiles::Missing
    } else if EXTENSION_FILES.iter().zip(&found).all(|((_, text), f)| f.as_deref() == Some(*text)) {
        ChromeFiles::Current
    } else {
        ChromeFiles::Stale
    }
}

/// Whether the manifest `file` points at `host`.
fn host_state(file: Option<PathBuf>, host: &Path) -> ChromeHostState {
    let Some(text) = file.and_then(|f| std::fs::read_to_string(f).ok()) else { return ChromeHostState::Missing };
    let Some(path) = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(str::to_string))
    else {
        return ChromeHostState::Missing;
    };
    // a link or a relative spelling of the same file counts; two paths that do not exist are not "the same"
    let same = path == host.to_string_lossy()
        || matches!((Path::new(&path).canonicalize(), host.canonicalize()), (Ok(a), Ok(b)) if a == b);
    if same {
        ChromeHostState::Ready
    } else {
        ChromeHostState::OldPath(path)
    }
}

/// What is in place for each browser on this machine, and the extension's files. Nothing about running browsers
/// (`running`, `not_answering` and `in_use` are for the caller to fill in).
pub fn inspect(p: &Places) -> ChromeInfo {
    ChromeInfo {
        hosts: present(p)
            .into_iter()
            .map(|b| ChromeHostInfo { browser: b.name.into(), state: host_state(manifest_file(b, p), &p.host) })
            .collect(),
        extension_dir: p.extension_dir.clone(),
        files: extension_files(&p.extension_dir),
        running: Vec::new(),
        not_answering: Vec::new(),
        in_use: None,
        just_set_up: false,
    }
}

/// [`inspect`], plus the browsers that answer right now (see `nexo_browser::AnyBrowser::available`; nothing is asked
/// of them or controlled) and what this session is using.
pub async fn check(p: &Places, in_use: Option<String>) -> ChromeInfo {
    let places = p.clone();
    let mut info = tokio::task::spawn_blocking(move || inspect(&places)).await.unwrap_or_else(|_| inspect(p));
    let (found, bad) = nexo_browser::AnyBrowser::available().await;
    info.running = found.into_iter().map(|b| ChromeRunning { id: b.id, name: b.name }).collect();
    info.not_answering = bad;
    info.in_use = in_use;
    info
}

#[cfg(test)]
mod tests;

//! `nexo`: the terminal coding harness. Wires configuration, providers, tools
//! and the agent together and hands them to the TUI or runs one request
//! headlessly.

// A terminal can disappear while we report the very error that ended the TUI.
// Keep diagnostics best effort and preserve the CLI's exit status for a closed pipe.
macro_rules! eprintln {
    () => { eprintln!("") };
    ($($arg:tt)*) => {{ use std::io::Write as _; let _ = writeln!(std::io::stderr(), $($arg)*); }};
}
macro_rules! eprint {
    ($($arg:tt)*) => {{ use std::io::Write as _; let _ = write!(std::io::stderr(), $($arg)*); }};
}
macro_rules! print {
    ($($arg:tt)*) => {{ use std::io::Write as _; $crate::output(write!(std::io::stdout(), $($arg)*)); }};
}
macro_rules! println {
    () => { println!("") };
    ($($arg:tt)*) => {{ use std::io::Write as _; $crate::output(writeln!(std::io::stdout(), $($arg)*)); }};
}

fn output(result: std::io::Result<()>) {
    if matches!(result, Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe) {
        std::process::exit(141);
    }
}

// musl's own allocator is slow when several threads allocate, and the Linux files are static (musl)
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod account;
mod acp;
mod antigravity;
mod api_browser;
mod api_call;
mod api_check;
mod api_cmd;
mod api_next;
mod api_tool;
mod api_watch;
mod api_ws;
mod audit_cmd;
#[cfg(feature = "bench")]
mod bench_cmd;
mod bin_cmd;
mod bin_managed;
mod bin_tool;
mod chrome_setup_cmd;
mod cli;
mod crash;
mod dbg_cmd;
mod export_cmd;
mod first_use;
mod headless;
mod mcp_cmd;
mod plugin_cmd;
mod re_cmd;
mod re_mcp;
mod schema;
mod sessions_live;
mod setup;
mod supervise;
mod team;
mod update;
mod wire_cmd;
mod worktree;

/// The stack of the thread the CLI runs on: what Linux gives a main thread.
const STACK: usize = 8 << 20;

/// The browser starts nexo as the native-messaging host of the nexo extension with the extension's origin as its
/// argument (`nexo chrome-extension://<id>/`, plus `--parent-window=N` on Windows); `nexo browser-host` does the same
/// by hand. Stdout belongs to the protocol, so this runs before anything else can print.
fn browser_host_mode() -> bool {
    let first = std::env::args().nth(1).unwrap_or_default();
    first == "browser-host" || first.starts_with("chrome-extension://")
}

fn run_browser_host() -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("nexo browser-host: {e}");
            return 1;
        }
    };
    // A nexo that was updated since the browser loaded the extension puts its files in place, and the host asks the
    // browser to load them.
    let dir = nexo_tools::browser::chrome_setup::extension_dir();
    let _ = nexo_tools::browser::chrome_setup::refresh_extension(&dir);
    let carried = nexo_browser_host::Carried {
        version: nexo_tools::browser::chrome_setup::extension_version(),
        on_disk: nexo_tools::browser::chrome_setup::extension_files(&dir) == nexo_core::agent::ChromeFiles::Current,
    };
    match rt.block_on(nexo_browser_host::run_stdio_with(Some(carried))) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("nexo browser-host: {e}");
            1
        }
    }
}

fn main() {
    #[cfg(windows)]
    update::fix_store_start_folder();
    if browser_host_mode() {
        std::process::exit(run_browser_host());
    }
    nexo_core::version::set(env!("NEXO_VERSION"));
    // The local UTC offset can only be read while the process has one thread.
    nexo_agent::budget::init_local_offset();
    crash::install();
    // As root, settings and sessions live under root's home even when sudo kept the caller's.
    nexo_core::paths::adopt_root_home();
    // The debugger keeps names and notes in the data dir; set once here, after the root home is adopted, so the
    // directory is the one every other command reads and the tool constructors touch no global.
    nexo_dbg::set_data_dir(nexo_core::paths::data_dir());
    // What each model's tokenizer counts against the measure of a request, kept from one run to the next.
    nexo_agent::keep_calibration_in(nexo_core::paths::data_dir().join("meters.json"));
    for old in nexo_core::paths::move_old_dirs() {
        eprintln!("nexo: moved {} into {}", old.display(), nexo_core::paths::home_dir().display());
    }
    // The CLI runs on a thread of its own with the stack Linux gives a main thread: Windows gives its main
    // thread 1 MiB, less than an unoptimised build of the CLI takes before it reads its arguments.
    let code = std::thread::Builder::new()
        .name("main".into())
        .stack_size(STACK)
        .spawn(|| {
            let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("nexo: cannot start the runtime: {e}");
                    return 1;
                }
            };
            rt.block_on(async {
                let code = cli::main().await;
                let mut over = std::pin::pin!(nexo_providers::login::renewals_over());
                if tokio::time::timeout(std::time::Duration::from_secs(1), over.as_mut()).await.is_err() {
                    eprintln!("nexo: a login is being renewed, one moment");
                    over.await;
                }
                code
            })
        })
        .map_err(|e| eprintln!("nexo: cannot start the main thread: {e}"))
        .map_or(1, |main| main.join().unwrap_or_else(|_| crash::after_main_panic()));
    // The interface let go of the screen by now: say what panicked underneath it, if anything did.
    crash::print_held();
    // `exit` runs no destructors: the audit log writes what it has queued first
    nexo_agent::audit::close_all();
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_debugger_data_dir_is_set_after_root_home_is_adopted() {
        // `main` cannot run in a test, so this pins the order in its source: adopt_root_home rewrites HOME and XDG_*,
        // and a data dir read before it points at the caller's ~/.nexo while `nexo bin` and `nexo dbg` read root's.
        let src = include_str!("main.rs");
        let body = &src[src.find("\nfn main()").expect("fn main")..src.find("\n#[cfg(test)]").expect("test module")];
        let adopt = body.find("nexo_core::paths::adopt_root_home();").expect("adopt_root_home call");
        let set = body.find("nexo_dbg::set_data_dir(").expect("set_data_dir call");
        assert!(adopt < set, "set_data_dir must come after adopt_root_home");
    }
}

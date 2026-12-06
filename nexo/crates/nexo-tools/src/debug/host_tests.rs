use super::*;

#[test]
fn the_host_is_named_from_the_target_the_binary_was_built_for() {
    assert_eq!(host_name("linux", "x86_64"), "Linux x86-64");
    assert_eq!(host_name("windows", "x86_64"), "Windows x86-64");
    assert_eq!(host_name("macos", "aarch64"), "macOS arm64");
    assert_eq!(host(), host_name(std::env::consts::OS, std::env::consts::ARCH));
    let d = Debug::new().spec().description;
    assert!(d.contains(&format!("({})", host())), "{d}");
}

#[test]
fn the_trace_lines_are_offered_only_where_the_host_has_system_calls() {
    let c = commands();
    assert_eq!(NO_SYSCALLS, cfg!(any(windows, target_os = "macos")));
    assert_eq!(c.contains("strace "), !NO_SYSCALLS, "{c}");
    assert_eq!(c.contains("catch syscall"), !NO_SYSCALLS, "{c}");
    // everything else is the same on every host
    assert!(
        c.contains("ltrace [names]")
            && c.contains("run [--main] [--env K=V]")
            && c.ends_with("detach, kill, end, sessions, help")
    );
    assert_eq!(COMPACT.contains("strace"), !NO_SYSCALLS);
}

#[test]
fn the_tool_is_offered_where_nexo_dbg_runs_programs() {
    assert_eq!(available(), nexo_dbg::runs_here());
    assert_eq!(available(), cfg!(all(target_arch = "x86_64", any(target_os = "linux", windows, target_os = "macos"))));
}

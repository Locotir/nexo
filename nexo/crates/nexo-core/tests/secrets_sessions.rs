//! One process may hold several sessions, each with its own project (ACP): the configuration of one does not turn off
//! the hiding that another turned on. The switch is one for the process, so this has a program of its own.

use nexo_core::{secrets, Config};

#[test]
fn a_session_does_not_turn_the_hiding_off_for_another() {
    let d = tempfile::tempdir().unwrap();
    for var in ["NEXO_CONFIG_DIR", "NEXO_DATA_DIR", "HOME"] {
        std::env::set_var(var, d.path().join("home"));
    }
    let load = |name: &str, hide: bool| {
        let root = d.path().join(name);
        std::fs::create_dir_all(root.join(".nexo")).unwrap();
        std::fs::write(root.join(".nexo/config.toml"), format!("[tools]\nhide_secrets = {hide}\n")).unwrap();
        assert_eq!(Config::load(&root).unwrap().tools.hide_secrets, hide, "{name}");
        secrets::on()
    };
    assert!(!load("plain", false), "off is the default");
    assert!(load("hides", true));
    assert!(load("plain", false), "the session of `hides` still runs");
}

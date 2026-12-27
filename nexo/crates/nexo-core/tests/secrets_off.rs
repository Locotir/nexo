//! With `[tools] hide_secrets` off nothing is masked and a text that looks like a mask is only text. The switch is one
//! for the process, so this has a program of its own.

use nexo_core::secrets;
use serde_json::json;

#[test]
fn off_means_that_nothing_is_touched() {
    let text = format!("api_key = \"{}\"", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
    let mask = |colons: &str| format!("[hidden{colons}github-{}]", "1a2b3c4d");
    let calls = [json!({ "command": format!("echo {}", mask(":")) }), json!({ "content": mask("::") })];
    assert_eq!(secrets::hide(&text), text, "off is the default");
    assert_eq!(secrets::split_word(b"cut at half"), 0);
    secrets::set_on(true);
    assert_eq!(secrets::split_word(b"cut at half"), 4);
    let hidden = secrets::hide(&text).into_owned();
    assert_ne!(hidden, text);
    assert!(secrets::reveal("bash", false, &calls[0]).is_err());
    secrets::set_on(false);
    assert_eq!(secrets::hide(&text), text);
    for args in calls.into_iter().chain([json!({ "content": hidden })]) {
        assert_eq!(*secrets::reveal("write", false, &args).unwrap(), args);
        assert!(secrets::kinds(&args).is_empty());
    }
    let typed = format!("echo {}", mask(":"));
    assert_eq!(secrets::typed(&typed), secrets::Typed::Run(typed.clone()));
}

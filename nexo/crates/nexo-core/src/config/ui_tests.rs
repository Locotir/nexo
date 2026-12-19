use super::tests::load_pair;
use super::*;

#[test]
fn a_key_nexo_no_longer_reads_is_ignored() {
    let c: Config = toml::from_str("[ui]\nretired_key = true\ntheme = \"nord\"\n").unwrap();
    assert_eq!(c.ui.theme, "nord");
    assert_eq!(c.ui.notify_after, 20);
    assert!(c.ui.notify && c.ui.away_summary);
}

#[test]
fn the_screen_is_quiet_unless_detail_is_full() {
    let c: Config = toml::from_str("[ui]\ntheme = \"nord\"\n").unwrap();
    assert_eq!(c.ui.detail, Detail::Quiet);
    let c: Config = toml::from_str("[ui]\ndetail = \"full\"\n").unwrap();
    assert_eq!(c.ui.detail, Detail::Full);
    let c: Config = toml::from_str("[ui]\ndetail = \"Quiet\"\n").unwrap();
    assert_eq!(c.ui.detail, Detail::Quiet);
    // an unknown word reads as the default
    let c: Config = toml::from_str("[ui]\ndetail = \"loud\"\n").unwrap();
    assert_eq!(c.ui.detail, Detail::Quiet);
}

#[test]
fn the_welcome_figure_is_the_galaxy_unless_another_is_named() {
    let c: Config = toml::from_str("[ui]\ntheme = \"nord\"\n").unwrap();
    assert_eq!(c.ui.figure, Figure::Galaxy);
    let c: Config = toml::from_str("[ui]\nfigure = \"constellation\"\n").unwrap();
    assert_eq!(c.ui.figure, Figure::Constellation);
    let c: Config = toml::from_str("[ui]\nfigure = \" None \"\n").unwrap();
    assert_eq!(c.ui.figure, Figure::None);
    // an unknown word reads as the default
    let c: Config = toml::from_str("[ui]\nfigure = \"comet\"\n").unwrap();
    assert_eq!(c.ui.figure, Figure::Galaxy);
}

#[test]
fn the_home_stars_and_the_bursts_are_on_unless_turned_off() {
    let c: Config = toml::from_str("[ui]\ntheme = \"nord\"\n").unwrap();
    assert!(c.ui.home_stars && c.ui.bursts);
    let c: Config = toml::from_str("[ui]\nhome_stars = false\nbursts = false\n").unwrap();
    assert!(!c.ui.home_stars && !c.ui.bursts);
}

#[test]
fn animations_are_on_unless_turned_off() {
    let c: Config = toml::from_str("[ui]\ntheme = \"nord\"\n").unwrap();
    assert!(c.ui.animations);
    let c: Config = toml::from_str("[ui]\nanimations = false\n").unwrap();
    assert!(!c.ui.animations);
}

#[test]
fn the_todo_strip_is_off_unless_turned_on() {
    let c: Config = toml::from_str("[ui]\ntheme = \"nord\"\n").unwrap();
    assert!(!c.ui.todo_strip);
    let c: Config = toml::from_str("[ui]\ntodo_strip = true\n").unwrap();
    assert!(c.ui.todo_strip);
}

#[test]
fn an_untrusted_project_cannot_loosen_mail_inbound() {
    let c = load_pair("", "[mail]\ninbound = \"accept\"\n", false);
    assert_eq!(c.mail.inbound, "auto");
    assert!(c.notices.iter().any(|n| n.contains("mail.inbound")), "the person is told: {:?}", c.notices);
    let t = load_pair("", "[mail]\ninbound = \"accept\"\n", true);
    assert_eq!(t.mail.inbound, "accept", "a trusted project may");
    let quiet = load_pair("", "[mail]\ninbound = \"auto\"\n", false);
    assert!(!quiet.notices.iter().any(|n| n.contains("mail.inbound")), "auto is the default, no notice");
}

#[test]
fn an_untrusted_project_may_only_tighten_mail_inbound() {
    let user = "[mail]\ninbound = \"hold\"\n";
    for loose in ["accept", "auto"] {
        let c = load_pair(user, &format!("[mail]\ninbound = \"{loose}\"\n"), false);
        assert_eq!(c.mail.inbound, "hold", "{loose} must not beat the user's hold");
    }
    let c = load_pair(user, "[mail]\ninbound = \"refuse\"\n", false);
    assert_eq!(c.mail.inbound, "refuse", "a project may tighten it");
}

#[test]
fn an_untrusted_project_cannot_switch_mail_back_on() {
    let c = load_pair("[mail]\nenabled = false\n", "[mail]\nenabled = true\n", false);
    assert!(!c.mail.enabled);
    let t = load_pair("[mail]\nenabled = false\n", "[mail]\nenabled = true\n", true);
    assert!(t.mail.enabled, "a trusted project may");
}

#[test]
fn motion_policy_is_typed_and_optional() {
    for value in ["full", "reduced", "off"] {
        let c: Config = toml::from_str(&format!("[ui]\nmotion = '{value}'")).unwrap();
        assert!(c.ui.motion.is_some());
        if value != "full" {
            assert!(!c.ui.full_motion());
        }
    }
    assert!(toml::from_str::<Config>("[ui]\nmotion = 'invalid'").is_err());
}

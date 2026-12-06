use super::*;

fn idx(text: &str) -> WordIndex {
    let mut w = WordIndex::new(true);
    w.feed(text, Src::Other);
    w
}

fn all(text: &str) -> Vec<String> {
    let mut v = Vec::new();
    tokens(text, |w| v.push(w.to_string()));
    v
}

#[test]
fn plain_english_and_spanish_words() {
    let w = idx("the configuración of the deployment in Madrid, el español y el niño pequeño");
    assert_eq!(w.suggest("configu").as_deref(), Some("ración"));
    assert_eq!(w.suggest("deploy").as_deref(), Some("ment"));
    assert_eq!(w.suggest("madr").as_deref(), Some("id"), "typed case kept, the tail from the word");
    assert_eq!(w.suggest("Madr").as_deref(), Some("id"));
    assert_eq!(w.suggest("espa").as_deref(), Some("ñol"));
    assert_eq!(w.suggest("pequ").as_deref(), Some("eño"));
    assert_eq!(w.suggest("CONFIGU"), None, "capitals inside the typed word must match exactly");
    assert_eq!(w.suggest("niñ"), None, "nino has 4 letters: below the minimum");
}

#[test]
fn hash_completes_from_three_chars() {
    let h = "3a7bd3e2360a3d29eea436fcfb7e44c735d117c42d1c1835420b6b9942dd4f1b";
    let w = idx(&format!("sha256: {h}\nok"));
    assert_eq!(w.suggest("3a7").as_deref(), Some(&h[3..]));
    assert_eq!(w.suggest("3a7bd3e").as_deref(), Some(&h[7..]));
    assert_eq!(w.suggest("3a8"), None);
}

#[test]
fn path_and_segments() {
    let w = idx("see crates/nexo-tui/src/app.rs:120 and /etc/hostname");
    assert_eq!(w.suggest("crates/ne").as_deref(), Some("xo-tui/src/app.rs"), "tie: the shorter, the bare path");
    assert_eq!(w.suggest("nexo-t").as_deref(), Some("ui/src/app.rs:120"));
    assert_eq!(w.suggest("crates/nexo-tui/src/app.rs:1").as_deref(), Some("20"));
    assert_eq!(w.suggest("crates/nexo-tui/src/app.rs").as_deref(), Some(":120"));
    // the bare path is a word too, and the segments
    assert!(all("crates/nexo-tui/src/app.rs:120").contains(&"crates/nexo-tui/src/app.rs".to_string()));
    assert_eq!(w.suggest("src/ap").as_deref(), Some("p.rs:120"));
    assert_eq!(w.suggest("crate").as_deref(), Some("s"));
    assert_eq!(w.suggest("/etc/host").as_deref(), Some("name"));
    assert_eq!(w.suggest("host").as_deref(), Some("name"), "four typed letters of a segment finish it");
}

#[test]
fn identifier_parts() {
    let t = all("call parse_header_value then ParseHeaderValue and foo_bar::bazqux_thing now");
    for want in ["parse_header_value", "parse_header_value", "ParseHeaderValue", "foo_bar::bazqux_thing"] {
        assert!(t.contains(&want.to_string()), "{want} in {t:?}");
    }
    for want in ["parse", "header", "value", "Parse", "Header", "Value", "bazqux", "thing"] {
        if want.len() >= MIN_LEN {
            assert!(t.contains(&want.to_string()), "piece {want} in {t:?}");
        }
    }
    let w = idx("call parse_header_value then ParseHeaderValue");
    assert_eq!(w.suggest("heade").as_deref(), Some("r"));
    assert_eq!(w.suggest("parse_h").as_deref(), Some("eader_value"));
}

#[test]
fn url_and_flag_stay_whole() {
    let w = idx("open https://x.dev/a/b?c=1 and git commit --no-verify now");
    assert_eq!(w.suggest("https://x.d").as_deref(), Some("ev/a/b?c=1"));
    assert_eq!(w.suggest("--no-v").as_deref(), Some("erify"));
    assert_eq!(w.suggest("no-ver").as_deref(), Some("ify"));
}

#[test]
fn case_rules() {
    let mut w = WordIndex::new(true);
    w.feed("Config Config Config config", Src::Other);
    w.feed("configuration", Src::Other);
    assert_eq!(w.suggest("Conf").as_deref(), Some("ig"), "exact case first");
    assert_eq!(w.suggest("conf").as_deref(), Some("ig"), "the commoner one");
    let w3 = idx("config config config Configuration");
    assert_eq!(w3.suggest("Conf").as_deref(), Some("iguration"), "exact case beats a commoner word");
    let w2 = idx("HashMap hashmap");
    assert_eq!(w2.suggest("HashM").as_deref(), Some("ap"));
    assert_eq!(w2.suggest("hashM"), None, "a capital inside must match exactly");
}

#[test]
fn recency_and_user_words_first() {
    let mut w = WordIndex::new(true);
    w.feed("alphabet alphabet alphabet alphabet", Src::Other);
    for _ in 0..(RECENT + 5) {
        w.feed("filler words here", Src::Other);
    }
    w.feed("alphanumeric", Src::User);
    assert_eq!(w.suggest("alph").as_deref(), Some("anumeric"), "the person's word beats a commoner one");
    let mut w = WordIndex::new(true);
    w.feed("oldest oldest", Src::Other);
    for _ in 0..(RECENT + 5) {
        w.feed("filler words here", Src::Other);
    }
    w.feed("olderly", Src::Other);
    assert_eq!(w.suggest("olde").as_deref(), Some("rly"), "recent beats frequent and old");
    let t = idx("zebra zebras");
    assert_eq!(t.suggest("zeb").as_deref(), Some("ra"), "tie: the shorter completion");
}

#[test]
fn never_shorter_or_equal() {
    let w = idx("deployment");
    assert_eq!(w.suggest("deployment"), None);
    assert_eq!(w.suggest("deploymen").as_deref(), Some("t"));
    assert_eq!(w.suggest("deploymentx"), None);
}

#[test]
fn secrets_excluded() {
    let h = "3a7bd3e2360a3d29eea436fcfb7e44c735d117c42d1c1835420b6b9942dd4f1b";
    let w = idx(&format!(
        "token=abc12345xyz\n\"password\": \"hunter2000\"\nAuthorization: Bearer eyJhbGciOiJIUzI1NiJ9abc\n\
             key sk-proj-abcdefghijk ghp_abcdefghijklmnop\nAPI_SECRET=zzzsecretvalue\n\
             url https://x.io/p?api_key=qqqqvalue1&x=2 hash {h}\nsession Zk3Jd9Qw7Lm2Xv8Rt5Yb1Nc4Hs6Pa0Ge9Uf\n"
    ));
    for typed in ["abc1", "hunt", "eyJh", "sk-p", "ghp_", "zzzs", "qqqq", "https://x.io", "Zk3J"] {
        assert_eq!(w.suggest(typed), None, "{typed}");
    }
    assert_eq!(w.suggest("3a7").as_deref(), Some(&h[3..]), "a hash next to secrets stays");
    let w = idx("my password reset page");
    assert_eq!(w.suggest("page"), None);
}

#[test]
fn min_length_and_min_typed() {
    let w = idx("tiny word words configuration");
    assert_eq!(w.suggest("tin"), None, "4 letters are not worth a ghost");
    assert_eq!(w.suggest("con"), Some("figuration".into()));
    assert_eq!(w.suggest("co"), None, "two typed characters: nothing");
    assert!(!all("tiny word").iter().any(|x| x == "tiny"));
}

#[test]
fn eviction_keeps_the_cap() {
    let mut w = WordIndex::new(true);
    w.feed("myusername wrote this", Src::User);
    for chunk in 0..50 {
        let s: String = (0..5000).map(|i| format!("w{chunk:03}x{i:05} ")).collect();
        w.feed(&s, Src::Other);
    }
    assert!(w.len() <= CAP + CAP / 10, "{}", w.len());
    assert_eq!(w.suggest("myuser").as_deref(), Some("name"), "the person's word outlives the rest");
}

#[test]
fn big_text_is_queued_and_pumped_in_slices() {
    let mut w = WordIndex::new(true);
    let s = "configuración deployment ".repeat(20_000);
    w.feed(&s, Src::Other);
    assert!(w.pending() > 0 || s.len() <= INLINE);
    let done = w.pump(100_000);
    assert!(done <= 100_000 && done > 0);
    w.flush();
    assert_eq!(w.pending(), 0);
    assert_eq!(w.stats.bytes_scanned, s.len() as u64);
    assert_eq!(w.suggest("configu").as_deref(), Some("ración"));
}

#[test]
fn while_deferring_even_a_small_text_waits_for_the_pump_and_order_is_kept() {
    let mut w = WordIndex::new(true);
    w.defer(true);
    w.feed("alphabetical ordering", Src::Other);
    assert_eq!((w.pending(), w.stats.bytes_scanned), (1, 0));
    assert_eq!(w.suggest("alphab"), None);
    w.defer(false);
    // a small text behind a queued one is queued too, so what came first is indexed first
    w.feed("alphabeticals", Src::Other);
    assert_eq!(w.pending(), 2);
    w.flush();
    assert_eq!(w.pending(), 0);
    assert_eq!(w.suggest("alphab").as_deref(), Some("etical"));
}

#[test]
fn secret_values_a_few_units_after_the_keyword_stay_out() {
    let w = idx("the password is hunter2xyz\nmy token was abcdef123456 ok\nsecret = the value zxcvbn99");
    for t in ["hunter", "hunter2", "abcdef", "zxcvbn"] {
        assert_eq!(w.suggest(t), None, "{t}");
    }
    // the next line is ordinary again
    let w = idx("the password is hunter2xyz\ndeployment finished");
    assert_eq!(w.suggest("deploy").as_deref(), Some("ment"));
}

#[test]
fn a_new_word_wins_over_an_alphabetical_flood() {
    let mut w = WordIndex::new(true);
    let flood: String = (0..20_000).map(|i| format!("con{i:016} ")).collect();
    w.feed(&flood, Src::Other);
    for i in 0..70 {
        w.feed(&format!("filler{i:04} text"), Src::Other);
    }
    w.feed("la configuración nueva", Src::Other);
    w.flush();
    assert_eq!(w.suggest("con").as_deref(), Some("figuración"));
}

#[test]
fn pump_never_splits_a_word() {
    let mut w = WordIndex::new(true);
    let first = "x ".repeat(40_000);
    w.feed(&first, Src::Other);
    w.feed("configuración deployment", Src::Other);
    w.pump(first.len() + 5);
    w.flush();
    assert_eq!(w.suggest("configu").as_deref(), Some("ración"));
    assert_eq!(w.suggest("confi").as_deref(), Some("guración"));
    assert_eq!(w.suggest("guraci"), None, "no stray half word");
}

#[test]
fn pump_cuts_after_a_multibyte_blank() {
    for blank in ['\u{a0}', '\u{3000}'] {
        let mut w = WordIndex::new(true);
        w.defer(true);
        w.feed(&format!("{}{blank}deployment pipeline", "a".repeat(50)), Src::Other);
        w.pump(60);
        w.flush();
        assert_eq!(w.suggest("deploy").as_deref(), Some("ment"), "blank {blank:?}");
    }
}

#[test]
fn off_means_nothing() {
    let mut w = WordIndex::new(false);
    w.feed("configuración", Src::User);
    assert!(w.is_empty());
    assert_eq!(w.suggest("configu"), None);
}

/// Noise of the 3-letter threshold: how often the first three letters of a word of ordinary
/// text give a ghost that is another word.
#[test]
fn noise_is_low() {
    let en = "the deployment pipeline builds every commit and runs the integration tests before \
                  the release candidate goes to staging where the team reviews the changes together \
                  with the product owner and decides whether the feature is ready for production";
    let es = "la configuración del servidor se guarda en el directorio principal y cada usuario \
                  puede cambiar las opciones desde la pantalla de ajustes antes de reiniciar el \
                  programa para que los cambios tengan efecto inmediatamente después";
    let text = format!("{en} {es}").repeat(3);
    let w = idx(&text);
    let words: Vec<&str> = text.split_whitespace().filter(|x| x.chars().count() >= 6).collect();
    let (mut shown, mut right, mut total) = (0, 0, 0);
    for word in &words {
        total += 1;
        let typed: String = word.chars().take(MIN_TYPED).collect();
        if let Some(s) = w.suggest(&typed) {
            shown += 1;
            let full = format!("{typed}{s}");
            if *word == full || word.starts_with(&full) {
                right += 1;
            }
        }
    }
    let wrong = shown - right;
    eprintln!("noise: {total} words, {shown} ghosts at {MIN_TYPED} letters, {right} right, {wrong} wrong");
    assert!(shown * 10 >= total * 5, "most 3-letter prefixes find a word");
    assert!(wrong * 100 <= shown * 25, "{wrong} of {shown} ghosts were another word");
}

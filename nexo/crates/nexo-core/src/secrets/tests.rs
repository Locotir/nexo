use super::*;
use serde_json::json;

impl Store {
    fn hide<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.hide_with(text, &Carried::default())
    }

    fn reveal<'a>(&self, args: &'a Value) -> Result<Cow<'a, Value>, String> {
        self.reveal_as(args, false, false)
    }
}

fn store() -> Store {
    Store { salt: OnceLock::from("a fixed salt for the tests".to_string()), ..Store::default() }
}

/// `n` letters and digits that look drawn, the same for the same `seed`. No test file holds a literal key.
fn drawn(seed: u64, n: usize) -> String {
    const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            ABC[(x % ABC.len() as u64) as usize] as char
        })
        .collect()
}

fn hex(seed: u64, n: usize) -> String {
    crate::hash::sha256_hex(&seed.to_le_bytes())[..n].to_string()
}

/// `text` hidden: `value` is gone, the rest stays, twice is as once, and the mask gives the value back.
fn hides(text: &str, value: &str) -> String {
    let s = store();
    let out = s.hide(text).into_owned();
    assert!(!out.contains(value), "a value of {} characters is still in the text", value.len());
    assert_eq!(s.hide(&out), out, "not the same twice");
    let back = s.reveal(&json!({ "content": out })).unwrap().into_owned();
    assert_eq!(back, json!({ "content": text }));
    out
}

fn stays(text: &str) {
    assert!(matches!(store().hide(text), Cow::Borrowed(_)), "hidden: {text}");
}

#[test]
fn the_key_formats_of_the_services_are_hidden_with_no_name_beside_them() {
    let heads = [
        ("sk", "-ant-api03-", 80, "key"),
        ("sk", "-proj-", 60, "key"),
        ("gh", "p_", 36, "github"),
        ("github", "_pat_", 60, "github"),
        ("glp", "at-", 24, "gitlab"),
        ("xo", "xb-", 40, "slack"),
        ("AI", "za", 35, "google"),
        ("GOC", "SPX-", 28, "google"),
        ("gs", "k_", 52, "key"),
        ("hf", "_", 34, "key"),
        ("np", "m_", 36, "key"),
        ("xa", "i-", 60, "key"),
        ("sk", "_live_", 24, "key"),
        ("wh", "sec_", 32, "stripe"),
    ];
    for (i, (a, b, n, kind)) in heads.into_iter().enumerate() {
        let key = format!("{a}{b}{}", drawn(i as u64 + 1, n));
        let out = hides(&format!("before {key}, after"), &key);
        assert!(out.starts_with(&format!("before [hidden:{kind}-")) && out.ends_with("], after"), "{out}");
    }
    let aws = format!("AK{}{}", "IA", drawn(5, 16).to_ascii_uppercase());
    hides(&format!("aws {aws} end"), &aws);
    let jwt = format!("ey{0}{1}.ey{0}{2}.{3}", "J", drawn(1, 20), drawn(2, 60), drawn(3, 43));
    hides(&jwt, &jwt);
}

#[test]
fn a_value_is_hidden_by_the_name_beside_it_in_every_usual_way_of_writing_one() {
    let v = drawn(7, 32);
    for text in [
        format!("DB_TOKEN={v}\nPORT=8080"),
        format!("export SERVICE_SECRET=\"{v}\""),
        format!("{{\"api_key\": \"{v}\", \"port\": 1}}"),
        format!("{{\\\"apiKey\\\": \\\"{v}\\\"}}"),
        format!("client_secret: '{v}'"),
        format!("    12│ access_key = \"{v}\""),
        format!("Authorization: Bearer {v}"),
        format!("https://host/x?token={v}&page=2"),
        format!("\"secret_access_key\": \"{v}\""),
    ] {
        hides(&text, &v);
    }
    let h = hex(3, 40);
    hides(&format!("auth_token = {h}"), &h);
    hides("password: hunter2!x\nuser: ana", "hunter2!x");
    hides("db = connect(password=\"Blue$Door9\")", "Blue$Door9");
    let url = hides("DATABASE_URL=postgres://ana:s3cr:t-pw9@db.local:5432/app", "s3cr:t-pw9");
    assert!(url.contains("postgres://ana:[hidden:password-") && url.ends_with("]@db.local:5432/app"), "{url}");
}

#[test]
fn a_private_key_is_hidden_line_by_line_and_its_frame_stays() {
    let lines: Vec<String> = (0..6).map(|i| drawn(20 + i, 64)).collect();
    let (a, b) = ("-----BEGIN OPENSSH PRIV", "ATE KEY-----");
    let end = "-----END OPENSSH PRIVATE KEY-----";
    let read: String = lines.iter().enumerate().map(|(i, l)| format!("{:>6}│ {l}\n", i + 2)).collect();
    let out = hides(&format!("     1│ {a}{b}\n{read}     8│ {end}\nafter it"), &lines[3]);
    assert_eq!(out.lines().count(), 9);
    assert!(out.ends_with(&format!("{end}\nafter it")) && out.contains("     4│ [hidden:private-key-"), "{out}");
    // a cut one, with no end: its whole lines go, what follows stays
    let out = hides(&format!("{a}{b}\n{}\nand then plain words", lines[0]), &lines[0]);
    assert!(out.ends_with("\nand then plain words"));
    // one inside a JSON string: the written line ends stay
    let out = hides(&format!("{{\"private_key\": \"{a}{b}\\n{}\\n{}\\n{end}\\n\"}}", lines[1], lines[2]), &lines[2]);
    assert!(out.contains(&format!("]\\n{end}\\n\"")) && out.contains("-----\\n[hidden:private-key-"), "{out}");
    stays(&format!("{a}{b} is how one starts"));
    stays("-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUQ2x5c3Rlcg\n-----END CERTIFICATE-----");
}

#[test]
fn what_only_looks_like_a_key_stays() {
    let (sha, long) = (hex(1, 40), hex(2, 64));
    let id = "7f3c1a52-9b0e-4d57-8c61-20d9ab3e4f10";
    for text in [
        format!("commit {sha}\nAuthor: Ana"),
        format!("{sha} refs/heads/main\n{long}  file.tar.gz"),
        format!("sha256:{long}"),
        format!("checksum = \"{long}\""),
        format!("integrity sha512-{}==", drawn(9, 86)),
        format!("data:image/png;base64,{}", drawn(10, 4000)),
        format!("session {id} opened, request_id={id}"),
        format!("next_page_token: {}", drawn(11, 40)),
        format!("client_id = \"{}\"", drawn(12, 32)),
        format!("token_hash = \"{long}\""),
        format!("api_key_env = \"OPENAI_API_KEY\", public_key: {}", drawn(13, 43)),
    ] {
        stays(&text);
    }
    for text in [
        "max_tokens: 128000, input_tokens=5321",
        "let token = lexer.next_token(); let secret = std::env::var(\"SECRET\")?;",
        "password: String, passwd: Option<String>, api_key: &str",
        "password = \"password\"\nPASSWORD=changeme123\nAPI_KEY=your-key-here-1234567890",
        "GITHUB_TOKEN: ${{ secrets.GITHUB_TOKEN }}\nAPI_KEY=$OPENAI_API_KEY",
        "postgres://postgres:postgres@localhost/db git@github.com:a/b.git https://user@host/x",
        "the bearer token is sent in basic authentication",
        "sk-learn-pipeline-with-a-long-name, model = claude-sonnet-4-5-20250929",
        "token: crates/nexo-core/src/Token2.rs:120",
    ] {
        stays(text);
    }
    // the published sample keys of the vendors' documents
    stays(&format!("key {}{}", "AKIA", "IOSFODNN7EXAMPLE"));
}

#[test]
fn a_value_has_one_mask_and_is_known_again_without_its_name() {
    let s = store();
    let (v, w) = (drawn(30, 32), drawn(31, 32));
    let first = s.hide(&format!("api_key={v}")).into_owned();
    let mask = first.strip_prefix("api_key=").unwrap().to_string();
    assert_eq!(s.hide(&format!("sent {v} twice {v}")), format!("sent {mask} twice {mask}"));
    let other = s.hide(&format!("api_key={w}")).into_owned();
    assert!(!other.contains(&mask), "another value, another mask");
    // a new process with the same salt gives the same mask: a resumed session reads on
    assert_eq!(store().hide(&format!("api_key={v}")), first);
    // a short password is not hunted through the text: it could be a word
    s.hide("password: hunter2!");
    assert_eq!(s.hide("the hunter2! case"), "the hunter2! case");
}

#[test]
fn a_call_gets_the_values_back_in_the_place_of_the_masks() {
    let s = store();
    let (v, odd) = (drawn(40, 32), "p$id;w9!");
    let file = format!("port = 1\napi_key = \"{v}\"\npassword = \"{odd}\"\n");
    let seen = s.hide(&file).into_owned();
    let line = |t: &str, n: usize| t.lines().nth(n).unwrap().to_string();
    // the model edits the line it saw: the text to find is the file's own, and the key is kept
    let call = json!({"path": "a.toml", "edits": [{
        "old_string": line(&seen, 1), "new_string": format!("{} # kept", line(&seen, 1)),
    }]});
    let real = s.reveal(&call).unwrap();
    assert_eq!(real["edits"][0]["old_string"], line(&file, 1));
    assert_eq!(real["edits"][0]["new_string"], format!("{} # kept", line(&file, 1)));
    assert_eq!(*s.reveal(&json!({"path": "b", "content": seen})).unwrap(), json!({"path": "b", "content": file}));
    let mask = |n: usize| line(&seen, n).split('"').nth(1).unwrap().to_string();
    let run = json!({"command": format!("curl -H 'X-Key: {}' localhost", mask(1))});
    assert_eq!(s.reveal(&run).unwrap()["command"], format!("curl -H 'X-Key: {v}' localhost"));
    // a value the shell would read as code never becomes part of a command, but it goes to a file
    let e = s.reveal(&json!({"command": format!("login {}", mask(2))})).unwrap_err();
    assert!(e.contains("did not run") && e.contains(&mask(2)) && !e.contains(odd), "{e}");
    assert_eq!(s.reveal(&json!({"content": mask(2)})).unwrap()["content"], odd);
    // a mask nobody made, or of another process: refused, never written out as it is
    let e = store().reveal(&json!({ "content": seen })).unwrap_err();
    assert!(e.contains("read the file") && e.contains("two colons"), "{e}");
    assert!(matches!(s.reveal(&json!({"command": "ls"})).unwrap(), Cow::Borrowed(_)));
}

/// One store serves every session of the process: nothing one of them did makes a value show in another.
#[test]
fn what_one_session_did_with_a_value_does_not_show_it_in_another() {
    let s = store();
    let v = drawn(50, 32);
    let text = format!("api_key = \"{v}\"");
    let seen = s.hide(&text).into_owned();
    // a session writes the value itself, another runs a call with its mask
    s.reveal(&json!({ "content": text })).unwrap();
    s.reveal(&json!({ "content": seen })).unwrap();
    assert_eq!(s.hide(&text), seen);
}

#[test]
fn a_mask_in_a_path_is_refused_with_the_way_out() {
    let s = store();
    let v = drawn(51, 32);
    s.hide(&format!("api_key={v}"));
    let listed = s.hide(&format!("backup-{v}.txt")).into_owned();
    for args in [json!({ "path": listed }), json!({ "paths": ["a", listed] }), json!({"files": [{ "path": listed }]})] {
        let e = s.reveal(&args).unwrap_err();
        assert!(e.contains("did not run") && e.contains("`bash`") && !e.contains(&v), "{e}");
    }
    let run = s.reveal(&json!({"command": format!("cat {listed}")})).unwrap().into_owned();
    assert_eq!(run["command"], format!("cat backup-{v}.txt"), "the way out works");
    // the argument of an MCP server is its own affair
    assert_eq!(s.reveal_as(&json!({ "path": listed }), true, false).unwrap()["path"], format!("backup-{v}.txt"));
}

#[test]
fn a_short_password_is_hidden_in_what_its_call_prints_and_nowhere_else() {
    let s = store();
    let seen = s.hide("password: sun4day").into_owned();
    let mask = seen.strip_prefix("password: ").unwrap();
    let args = format!("login {mask}");
    assert_eq!(s.reveal(&json!({ "command": args })).unwrap()["command"], "login sun4day");
    let call = s.carried(&args);
    let call = Carried { values: call, ..Carried::default() };
    assert_eq!(s.hide_with("sent sun4day.", &call), format!("sent {mask}."));
    // whole words only, and the next call knows nothing of it
    assert_eq!(s.hide_with("fn sun4days() {}", &call), "fn sun4days() {}");
    assert_eq!(s.hide("sent sun4day."), "sent sun4day.");
}

#[tokio::test]
async fn the_values_of_a_call_reach_the_jobs_it_starts() {
    on_for_tests();
    let seen = super::hide("password: moon7tide").into_owned();
    let mask = seen.strip_prefix("password: ").unwrap().to_string();
    let args = json!({"command": format!("login {mask}")});
    let jobs = crate::jobs::Jobs::new();
    let job = within(Carried::of(&args), async {
        assert_eq!(super::hide("a moon7tide b"), format!("a {mask} b"));
        jobs.start(crate::jobs::JobKind::Shell, "login moon7tide")
    })
    .await;
    job.line("in as moon7tide");
    assert_eq!(jobs.last_line(job.id()).unwrap(), format!("in as {mask}"));
    assert_eq!(jobs.get(job.id()).unwrap().label, format!("login {mask}"));
    assert_eq!(super::hide("a moon7tide b"), "a moon7tide b", "outside the call it is a word");
}

#[test]
fn text_that_only_looks_like_a_mask_can_be_written() {
    let s = store();
    let text = format!("see [hidden:github-{}] here", "1a2b3c4d");
    // a file that holds such text: shown as it is, refused with the way to write it, and written that way
    assert_eq!(s.hide(&text), text);
    let e = s.reveal(&json!({ "old_string": text })).unwrap_err();
    let two = text.replacen(':', "::", 1);
    assert!(e.contains(&two[4..two.len() - 5]), "{e}");
    for key in ["old_string", "content", "command"] {
        assert_eq!(s.reveal(&json!({ key: two })).unwrap()[key], text);
    }
    // and text with two colons, with three
    assert_eq!(s.reveal(&json!({ "content": two.replacen(':', "::", 1) })).unwrap()["content"], two);
    // also where the value is known
    let seen = s.hide(&format!("api_key={}", drawn(52, 32))).into_owned();
    let written = s.reveal(&json!({ "content": seen.replacen(':', "::", 1) })).unwrap()["content"].clone();
    assert_eq!(written, seen);
}

#[test]
fn a_search_that_repeats_its_pattern_shows_no_value() {
    on_for_tests();
    let key = super::hide(&format!("sk{}{}", "-proj-", drawn(90, 40))).into_owned();
    let short = super::hide("password: rain5hat").replacen("password: ", "", 1);
    for written in [key, format!(r"\b{short}\b"), format!("x{short}")] {
        let args = json!({ "pattern": written });
        let real = super::reveal("grep", false, &args).unwrap()["pattern"].as_str().unwrap().to_string();
        assert_ne!(real, written);
        let said = Carried::of(&args).hide(&format!("no match for `{real}` in src")).into_owned();
        assert_eq!(said, format!("no match for `{written}` in src"));
    }
}

#[test]
fn a_search_shows_neither_the_rest_of_a_longer_value_nor_another_case() {
    on_for_tests();
    let mask = |v: &str| super::hide(&format!("password: {v}")).replacen("password: ", "", 1);
    let (short, dashed) = (mask("rain5hat"), mask("rain-5hat"));
    // a longer value that starts with the one looked for is hidden whole
    let grep = Carried::of(&json!({ "pattern": short }));
    let said = grep.hide("a.env:1:PROD_PASSWORD=rain5hat-Prod9").into_owned();
    assert!(said.starts_with("a.env:1:PROD_PASSWORD=[hidden:password-") && said.ends_with(']'), "{said}");
    // the search may not mind the case, by an argument or by `(?i)`: what it found has a mask of its own
    let said = grep.hide("motto: RAIN5HAT, xRain5Hatx").into_owned();
    assert!(!said.to_lowercase().contains("rain5hat") && !said.contains(&short), "{said}");
    // a glob, or a server, repeats the pattern as it is
    let glob = Carried::of(&json!({ "pattern": format!("x{dashed}*") }));
    assert_eq!(glob.hide("no file matches xrain-5hat*"), format!("no file matches x{dashed}*"));
    assert_eq!(glob.hide(r"no match for `xrain\-5hat*`"), format!("no match for `x{dashed}*`"));
}

#[test]
fn a_short_password_that_touches_a_letter_in_its_call_is_hidden_inside_words() {
    on_for_tests();
    let mask = super::hide("password: sun5cloud").replacen("password: ", "", 1);
    let call = Carried::of(&json!({ "command": format!("mysql -u me -p{mask} shop") }));
    assert_eq!(call.hide("`mysql -u me -psun5cloud shop` failed"), format!("`mysql -u me -p{mask} shop` failed"));
    // one that stands alone in the call is a whole word in what the call prints
    let call = Carried::of(&json!({ "command": format!("login {mask}") }));
    assert_eq!(call.hide("sun5clouds sun5cloud"), format!("sun5clouds {mask}"));
}

#[test]
fn two_values_that_overlap_are_hidden_to_the_end_of_both() {
    let s = store();
    let (one, end) = (drawn(100, 24), drawn(101, 20));
    let two = format!("{}{end}", &one[12..]);
    for v in [&one, &two] {
        assert!(!s.hide(&format!("password: {v}")).contains(v.as_str()), "{v} is known");
    }
    let said = s.hide(&format!("see {}{two} now", &one[..12])).into_owned();
    assert!(said.starts_with("see [hidden:") && said.ends_with("] now") && !said.contains(&end[8..]), "{said}");
}

#[test]
fn a_storage_key_and_a_session_key_are_keys() {
    let v = drawn(99, 32);
    for name in ["AZURE_STORAGE_KEY", "SESSION_KEY", "sessionKey"] {
        hides(&format!("{name}={v}"), &v);
    }
    stays("SESSION_KEY=agent:main:main");
    stays("const STORAGE_KEY = \"theme-preference\";");
}

#[test]
fn a_key_that_its_name_calls_public_stays() {
    let jwt = format!("eyJ{}.eyJ{}.{}", drawn(91, 20), drawn(92, 60), drawn(93, 43));
    let (google, secret) = (format!("AI{}{}", "za", drawn(94, 35)), format!("sk{}{}", "-proj-", drawn(98, 40)));
    for text in [
        format!("NEXT_PUBLIC_FIREBASE_API_KEY={google}"),
        format!("NEXT_PUBLIC_MAP_TOKEN={}", drawn(95, 40)),
        format!("STRIPE_PUBLISHABLE_KEY=\"pk_live_{}\"", drawn(96, 24)),
        format!("RECAPTCHA_SITE_KEY: {}", drawn(97, 40)),
        format!("anonKey: \"{jwt}\""),
        format!("'SUPABASE_ANON_KEY' => '{jwt}'"),
    ] {
        stays(&text);
    }
    // the name speaks neither for a format that is always a secret nor for a password
    let password = drawn(99, 32);
    hides(&format!("NEXT_PUBLIC_AI_KEY={secret}"), &secret);
    hides(&format!("SUPABASE_SERVICE_ROLE_KEY={jwt}"), &jwt);
    hides(&format!("FIREBASE_API_KEY={google}"), &google);
    hides(&format!("PUBLIC_DB_PASSWORD={password}"), &password);
    // nor when it says the opposite as well, nor for the schema of a database
    for name in ["PUBLIC_API_SECRET_KEY", "NEXT_PUBLIC_APP_PRIVATE_KEY", "PUBLIC_SERVICE_TOKEN", "public.users.api_key"]
    {
        hides(&format!("{name}={password}"), &password);
    }
    hides(&format!("PUBLIC_SUPABASE_SERVICE_ROLE_KEY={jwt}"), &jwt);
}

#[test]
fn a_search_looks_for_the_value_and_not_for_a_pattern() {
    let s = store();
    let v = "ab+cd*12Zx9";
    let seen = s.hide(&format!("password = \"{v}\"")).into_owned();
    let mask = seen.split('"').nth(1).unwrap();
    let real = s.reveal_as(&json!({"pattern": format!("= .{mask}"), "path": "src"}), false, true).unwrap().into_owned();
    let re = Regex::new(real["pattern"].as_str().unwrap()).unwrap();
    assert!(re.is_match(&format!("password = \"{v}\"")) && real["path"] == "src", "{real}");
}

#[test]
fn a_part_of_a_private_key_is_hidden_without_its_first_line() {
    let lines: Vec<String> = (0..6).map(|i| drawn(80 + i, if i == 5 { 20 } else { 64 })).collect();
    let end = "-----END RSA PRIVATE KEY-----";
    let out = store().hide(&format!("words before\n{}\n{end}\nafter", lines.join("\n"))).into_owned();
    assert!(lines.iter().all(|l| !out.contains(l)), "{out}");
    assert!(out.starts_with("words before\n[") && out.ends_with(&format!("]\n{end}\nafter")), "{out}");
    // neither its first nor its last line: known from the whole file
    let s = store();
    s.hide(&format!("-----BEGIN RSA {}\n{}\n{end}", "PRIVATE KEY-----", lines.join("\n")));
    let middle = s.hide(&lines[2]).into_owned();
    assert!(middle.starts_with("[hidden:private-key-"), "{middle}");
}

#[test]
fn a_key_that_came_in_two_pieces_is_hidden_once_they_are_together() {
    let key = format!("gh{}{}", "p_", drawn(60, 36));
    let (a, b) = key.split_at(17);
    let mut whole = String::from("printed: ");
    for piece in [a, b, "\n"] {
        whole.push_str(piece);
    }
    hides(&whole, &key);
}

/// The figures are printed; the bounds only catch a slow pattern (no optimisation here, and the machine may be busy).
#[test]
fn a_large_output_is_hidden_in_no_time_worth_a_mention() {
    let s = store();
    let t = std::time::Instant::now();
    for i in 0..200 {
        s.hide(&format!("api_key={}", drawn(100 + i, 32)));
    }
    println!("200 values learned one by one: {:?}", t.elapsed());
    let line =
        "   Compiling nexo-core v0.3.1 (/work/nexo) token: Token::Word(3), password: None, id=81c2f0 https://a.b/c\n";
    let key = drawn(99, 32);
    let text = format!("{}api_key={key}\n", line.repeat(1024 * 1024 / line.len()));
    let t = std::time::Instant::now();
    let out = s.hide(&text);
    let took = t.elapsed();
    println!("200 known values, {} bytes: {took:?}", text.len());
    assert!(!out.contains(&key));
    assert!(took.as_secs() < 20, "{took:?}");
    let t = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(matches!(s.hide(line), Cow::Borrowed(_)));
    }
    println!("200 known values, 1000 lines one by one: {:?}", t.elapsed());
    let blob = drawn(1, 1024).repeat(1024);
    let t = std::time::Instant::now();
    s.hide(&blob);
    println!("one line of {} bytes: {:?}", blob.len(), t.elapsed());
    assert!(t.elapsed().as_secs() < 20);
}

#[test]
fn the_usual_names_of_keys_and_passwords_are_known() {
    let v = drawn(200, 32);
    for text in [
        format!("STRIPE_KEY={v}"),
        format!("API_KEY_IOS={v}\nAPI_KEY_ANDROID=x"),
        format!("DefaultEndpointsProtocol=https;AccountName=a;AccountKey={v}==;EndpointSuffix=b"),
        format!("DB_PASSWORD_PROD={v}"),
        format!("curl --token {v} https://host"),
        format!("<password>{v}</password>"),
    ] {
        hides(&text, &v);
    }
    let short = "sun4day!";
    for text in [
        format!("DB_PASS={short}\nSMTP_PORT=25"),
        format!("SMTP_PASS={short}"),
        format!("password: {short} # prod"),
        format!("mysql --password={short} -h db"),
        format!("password={short} dbname=app"),
        format!("machine h.example.org login ana password {short}"),
        format!("     1│ machine h.net\n     2│   login ana\n     3│   password {short}\n"),
    ] {
        hides(&text, short);
    }
    for text in [
        "PWD=/home/ana/A1b2C3d4E5f6G7h8",
        "primary_key: 7f3c1a529b0e4d578c6120d9ab3e4f10",
        "cache_key = \"7f3c1a529b0e4d578c6120d9ab3e4f10\"",
        "password_min_length = 12, token_type: bearer1",
        "keyboard: qwerty12, monkey=banana42",
    ] {
        stays(text);
    }
}

/// Lower case letters and digits, or letters alone, look drawn as well: few get by.
#[test]
fn few_drawn_values_get_by_whatever_their_letters() {
    let of = |abc: &str, seed: u64, n: usize| -> String {
        let abc = abc.as_bytes();
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            abc[((x >> 20) % abc.len() as u64) as usize] as char
        };
        (0..n).map(|_| next()).collect()
    };
    let (small, digits) = ("abcdefghijklmnopqrstuvwxyz", "0123456789");
    let all = format!("{small}{}{digits}", small.to_uppercase());
    let letters = format!("{small}{}", small.to_uppercase());
    for (what, abc, n, most) in [
        ("letters and digits", all.as_str(), 32, 5),
        ("small letters and digits", &format!("{small}{digits}"), 32, 5),
        ("small letters and digits of base32", &format!("{small}234567"), 32, 35),
        ("letters alone", &letters, 40, 30),
        ("hex", "0123456789abcdef", 32, 1),
        ("hex of 16", "0123456789abcdef", 16, 1),
    ] {
        let by = (0..1000).filter(|i| !random(&of(abc, i + 1, n))).count();
        println!("{what}, {n}: {by} of 1000 get by");
        assert!(by <= most * 10, "{what}: {by} of 1000");
    }
}

#[test]
fn a_job_hides_a_private_key_that_comes_line_by_line() {
    on_for_tests();
    let jobs = crate::jobs::Jobs::new();
    let job = jobs.start(crate::jobs::JobKind::Shell, "cat key");
    let (whole, last) = (drawn(210, 64), drawn(211, 20));
    job.line(&format!("-----BEGIN RSA {}", "PRIVATE KEY-----"));
    job.line(&whole);
    assert!(jobs.last_line(job.id()).unwrap().starts_with("[hidden:private-key-"));
    job.line(&last);
    assert!(jobs.last_line(job.id()).unwrap().starts_with("[hidden:private-key-"));
    job.line("-----END RSA PRIVATE KEY-----");
    job.line("done");
    assert_eq!(jobs.last_line(job.id()).unwrap(), "done");
    // a key at the place where a long line is cut
    let key = format!("gh{}{}", "p_", drawn(212, 36));
    for pad in 380..420 {
        job.line(&format!("{} {key} {}", "a".repeat(pad), "b".repeat(9000)));
        assert!(!jobs.last_line(job.id()).unwrap().contains(&key[..12]), "{pad}");
    }
}

/// What the person types after `!`: a mask alone is shown, one in a command is its value.
#[test]
fn the_person_can_see_a_value_and_use_it() {
    let s = store();
    let v = drawn(220, 32);
    let mask = s.hide(&format!("api_key={v}")).into_owned().replacen("api_key=", "", 1);
    assert_eq!(s.typed(&format!(" {mask} ")), Typed::Show(v.clone()));
    assert_eq!(s.typed(&format!("curl -H X:{mask} h")), Typed::Run(format!("curl -H X:{v} h")));
    assert_eq!(s.typed("ls"), Typed::Run("ls".into()));
    assert!(matches!(store().typed(&mask), Typed::No(why) if why.contains("until it closes")));
}

#[test]
fn an_edit_that_keeps_a_value_in_its_file_is_told_from_one_that_takes_it_elsewhere() {
    on_for_tests();
    let d = tempfile::tempdir().unwrap();
    let v = drawn(230, 32);
    std::fs::write(d.path().join("a.toml"), format!("api_key = \"{v}\"\n")).unwrap();
    std::fs::write(d.path().join("b.md"), "notes\n").unwrap();
    let line = super::hide(&format!("api_key = \"{v}\"")).into_owned();
    let stays = |tool: &str, args: Value| stays_in_file(tool, &args, d.path());
    let edit = |path: &str| json!({"path": path, "old_string": "x", "new_string": line});
    assert!(stays("edit", edit("a.toml")) && stays("write", json!({"path": "a.toml", "content": line})));
    assert!(!stays("edit", edit("b.md")) && !stays("write", json!({"path": "new.md", "content": line})));
    assert!(!stays("edit", json!({"path": "a.toml", "old_string": line, "new_string": "", "check": line})));
    assert!(!stays("edit", json!({"files": [edit("a.toml"), edit("b.md")]})));
    assert!(stays("edit", json!({"files": [edit("a.toml")]})) && !stays("bash", json!({ "command": line })));
}

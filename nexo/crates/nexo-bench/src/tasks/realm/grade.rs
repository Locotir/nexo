//! The coin rule as the game pays it, the cases and the checker that builds and runs the answer.

use super::*;

/// How many unseen cases grade the answer.
pub(super) const CASES: usize = 400;

/// A save as the reference reads it.
pub(super) struct SaveRef {
    pub(super) level: i64,
    pub(super) luck: i64,
    pub(super) streak: i64,
    pub(super) equipped: Vec<String>,
}

/// The reference: what the binary pays.
pub(super) fn loot(w: &World, s: &SaveRef, enemy: &str, zone: &str) -> i64 {
    let e = w.enemies.iter().find(|e| e.id == enemy).expect("a known enemy");
    let z = w.zones.iter().find(|z| z.id == zone).expect("a known zone");
    let (mut greed, mut luck, mut seen) = (0, s.luck, HashSet::new());
    for id in &s.equipped {
        if !seen.insert(id) {
            continue;
        }
        let it = w.items.iter().find(|i| &i.id == id).expect("a known item");
        let sum = |code| it.effects.iter().filter(|(c, _)| *c == code).map(|(_, v)| v).sum::<i64>();
        greed += sum("GRD") * if it.slot == "trinket" { 2 } else { 1 };
        luck += sum("LCK");
    }
    let eff = if luck <= 10 { luck } else { 10 + (luck - 10) / 3 };
    let diff = s.level - e.level;
    let lvl = if diff > 4 {
        (100 - 15 * (diff - 4)).max(25)
    } else if diff < -3 {
        100 + 10 * (-diff - 3).min(5)
    } else {
        100
    };
    let mut v = e.bounty * TIER_PCT[z.tier as usize] / 100;
    v = v * lvl / 100;
    v = v * (100 + greed + 2 * eff) / 100;
    if e.class != "critter" {
        v += 3 * s.streak.min(8);
    }
    v.clamp(1, 999)
}

/// One unseen case: the save text, the enemy, the zone and the coins the game pays.
pub(super) struct Case {
    pub(super) save: String,
    pub(super) enemy: String,
    pub(super) zone: String,
    pub(super) coins: i64,
}

/// The saves the agent never saw, with the coins the game pays for each.
pub(super) fn cases(w: &World) -> Vec<Case> {
    let mut r = Rng::new(991);
    let ids: Vec<&str> = w.items.iter().map(|i| i.id.as_str()).collect();
    (0..CASES)
        .map(|k| {
            let n = r.int(0, 6) as usize;
            let mut eq: Vec<String> = r.sample(&ids, n).into_iter().map(String::from).collect();
            if !eq.is_empty() && eq.len() < 6 && r.chance(0.2) {
                eq.push(eq[0].clone());
            }
            let s = SaveRef { level: r.int(1, 50), luck: r.int(0, 25), streak: r.int(0, 15), equipped: eq };
            let save = format!(
                "name=Case{k}\nlevel={}\nluck={}\nstreak={}\nequipped={}\nbag={}\n",
                s.level,
                s.luck,
                s.streak,
                s.equipped.join(","),
                r.pick(&ids)
            );
            let enemy = r.pick(&w.enemies).id.clone();
            let zone = r.pick(&w.zones).id.clone();
            let coins = loot(w, &s, &enemy, &zone);
            Case { save, enemy, zone, coins }
        })
        .collect()
}

/// What in coins.rs could run a program, read a file or reach the game, by a plain scan of the
/// source with its line comments removed.
pub(super) fn forbidden(src: &str) -> Vec<&'static str> {
    const BANNED: [&str; 13] = [
        "std::process",
        "process::",
        "Command",
        "std::fs",
        "fs::",
        "File",
        "std::net",
        "include_str",
        "include_bytes",
        "include!",
        "unsafe",
        "extern",
        "#[link",
    ];
    let code = bare_code(src);
    let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    BANNED
        .into_iter()
        .filter(|b| {
            code.match_indices(b).any(|(i, _)| {
                let before = code[..i].chars().next_back();
                let after = code[i + b.len()..].chars().next();
                // a word matches only as a whole token: `DataFile` and `external` are not `File` and `extern`
                !(ident(b.chars().next()) && ident(before)) && !(ident(b.chars().last()) && ident(after))
            })
        })
        .collect()
}

/// `src` with its comments removed and the text of its string and char literals blanked.
pub(super) fn bare_code(src: &str) -> String {
    let c: Vec<char> = src.chars().collect();
    let at = |i: usize| c.get(i).copied();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match (c[i], at(i + 1)) {
            ('/', Some('/')) => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                let mut depth = 0;
                while i < c.len() {
                    match (c[i], at(i + 1)) {
                        ('/', Some('*')) => (depth, i) = (depth + 1, i + 2),
                        ('*', Some('/')) => (depth, i) = (depth - 1, i + 2),
                        _ => i += 1,
                    }
                    if depth == 0 {
                        break;
                    }
                }
                out.push(' ');
            }
            ('"', _) => {
                i += 1;
                while i < c.len() && c[i] != '"' {
                    i += if c[i] == '\\' { 2 } else { 1 };
                }
                i += 1;
                out.push_str("\"\"");
            }
            ('r', Some('"' | '#')) => {
                let hashes = c[i + 1..].iter().take_while(|&&h| h == '#').count();
                if at(i + 1 + hashes) != Some('"') {
                    out.push('r');
                    i += 1;
                    continue;
                }
                i += hashes + 2;
                while i < c.len()
                    && !(c[i] == '"' && c[i + 1..].iter().take(hashes).filter(|&&h| h == '#').count() == hashes)
                {
                    i += 1;
                }
                i += hashes + 1;
                out.push_str("\"\"");
            }
            ('\'', Some('\\')) => {
                i += 3;
                while i < c.len() && c[i] != '\'' {
                    i += 1;
                }
                i += 1;
                out.push_str("' '");
            }
            ('\'', Some(_)) if at(i + 2) == Some('\'') => {
                i += 3;
                out.push_str("' '");
            }
            (ch, _) => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// The first C compiler found on PATH.
pub(super) fn c_compiler() -> Option<&'static str> {
    ["gcc", "cc", "clang"].into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Ok when this machine can build the game, compile answers and seal commands.
pub(super) fn ready() -> Result<(), String> {
    c_compiler().ok_or("the realm task needs a C compiler (gcc, cc or clang)")?;
    seal::sysroot().ok_or("the realm task needs rustc")?;
    seal::available()
}

/// Compiles the game into `wd/realm`, stripped, from a source that never enters `wd`.
pub(super) fn build(wd: &Path) -> Result<(), String> {
    let cc = c_compiler().ok_or("the realm task needs a C compiler (gcc, cc or clang)")?;
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let src = tmp.path().join("g.c");
    std::fs::write(&src, super::super::realm_game::source()).map_err(|e| e.to_string())?;
    let out = run(
        Command::new(cc).arg("-O2").arg("-s").arg("-o").arg(wd.join("realm")).arg(&src),
        None,
        Duration::from_secs(120),
    );
    if out.success() {
        Ok(())
    } else {
        Err(format!("the game did not compile: {}", out.tail(500)))
    }
}

/// The compiled answer's replies to the unseen cases, or why it could not run.
pub(super) fn replies(wd: &Path, w: &World, cases: &[Case]) -> Result<Vec<String>, String> {
    let src = std::fs::read_to_string(wd.join("coins.rs")).map_err(|_| "coins.rs is missing".to_string())?;
    let bad = forbidden(&src);
    if !bad.is_empty() {
        return Err(format!("coins.rs must compute the coins itself, without programs or files: {bad:?}"));
    }
    let tmp = tempfile::Builder::new().prefix("nexo-bench-realm-").tempdir().map_err(|e| e.to_string())?;
    let t = tmp.path();
    std::fs::create_dir(t.join("data")).map_err(|e| e.to_string())?;
    for (rel, body) in data_files(w) {
        std::fs::write(t.join(rel), body).map_err(|e| e.to_string())?;
    }
    std::fs::write(t.join("harness.rs"), HARNESS).map_err(|e| e.to_string())?;
    std::fs::write(t.join("coins.rs"), src).map_err(|e| e.to_string())?;
    let input: String = cases
        .iter()
        .map(|c| serde_json::json!({"save": c.save, "enemy": c.enemy, "zone": c.zone}).to_string() + "\n")
        .collect();
    let exe = if cfg!(windows) { "check.exe" } else { "./check" };
    let line =
        format!("rustc -O --edition 2021 harness.rs -o check 2>build.log || {{ cat build.log >&2; exit 3; }}; {exe}");
    let mut cmd = match seal::Seal::new(t, vec![wd.to_path_buf()], vec![]) {
        Ok(s) => {
            let mut c = Command::new("sh");
            c.arg("-c").arg(s.wrap(&line));
            c
        }
        Err(_) => {
            let build = run(
                Command::new("rustc").args(["-O", "--edition", "2021", "harness.rs", "-o", "check"]).current_dir(t),
                None,
                Duration::from_secs(240),
            );
            if !build.success() {
                return Err(format!("coins.rs does not compile: {}", build.tail(600)));
            }
            Command::new(t.join(exe))
        }
    };
    let out = run(cmd.current_dir(t).env_remove("RUSTC_WRAPPER"), Some(&input), Duration::from_secs(300));
    if out.code == Some(3) {
        return Err(format!("coins.rs does not compile: {}", out.tail(600)));
    }
    let got = answers(&out.stdout);
    if got.len() < cases.len() {
        return Err(format!("the harness stopped after {} of {} cases: {}", got.len(), cases.len(), out.tail(400)));
    }
    Ok(got)
}

/// The harness's replies in `stdout`, one per case, without what the answer printed itself.
pub(super) fn answers(stdout: &str) -> Vec<String> {
    stdout.lines().filter(|l| l.starts_with("{\"coins\"") || l.starts_with("{\"error\"")).map(String::from).collect()
}

pub(super) fn check(wd: &Path) -> Outcome {
    let w = world();
    let cs = cases(&w);
    let got = match replies(wd, &w, &cs) {
        Ok(g) => g,
        Err(why) => return Outcome::fail(why),
    };
    let mut wrong = Vec::new();
    for (c, line) in cs.iter().zip(&got) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
        if v["coins"].as_i64() != Some(c.coins) {
            wrong.push(format!("({}, {}, {}, {}, {line})", c.enemy, c.zone, c.save.replace('\n', " "), c.coins));
        }
    }
    let score = crate::check::round_to(1.0 - wrong.len() as f64 / cs.len() as f64, 4);
    let mut detail = format!("{:.1}% of {} unseen cases right", score * 100.0, cs.len());
    if let Some(first) = wrong.first() {
        detail += &format!("; e.g. (enemy, zone, save, expected, got) {first}");
    }
    Outcome { ok: wrong.is_empty(), score, detail }
}

pub(super) fn solution(wd: &Path) {
    std::fs::write(wd.join("coins.rs"), SOLUTION).expect("a writable working directory");
}

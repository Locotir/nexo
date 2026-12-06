//! Which files a write tool or a shell command writes, and how much of them.

use super::*;

/// Arguments that hold the whole new text of a file.
pub(super) const CONTENT_KEYS: [&str; 5] = ["content", "file_text", "contents", "new_content", "text"];
/// Write tools that change a part of a file (unless asked to create it).
pub(super) static PARTIAL: LazyLock<Re> = LazyLock::new(|| Re::new(r"(edit|patch|replace|insert|apply)", I));

/// The whole text a write call puts in its file (`write`, `write_file`, `Write`, `create`, an editor's
/// `create` command); `None` for an edit of a part of it.
pub fn full_write<'a>(name: &str, args: Option<&'a Value>) -> Option<&'a str> {
    let a = args?.as_object()?;
    if PARTIAL.is_match(name) && a.get("command").and_then(Value::as_str) != Some("create") {
        return None;
    }
    CONTENT_KEYS.iter().find_map(|k| a.get(*k).and_then(Value::as_str))
}

/// Characters of the text arguments of an edit (what it removes and what it puts), its path left out.
pub fn edit_size(args: Option<&Value>) -> usize {
    let Some(a) = args.and_then(Value::as_object) else { return 0 };
    let mut n = 0;
    for (k, v) in a {
        if PATH_KEYS.contains(&k.as_str()) {
            continue;
        }
        n += match v {
            Value::String(s) => s.chars().count(),
            other => other.to_string().chars().count(),
        };
    }
    n
}

pub(super) const FILE: &str = r"([\w.][\w./-]*\.\w+)";
pub(super) static SHELL_WRITES: LazyLock<Vec<Re>> = LazyLock::new(|| {
    vec![
        Re::new(&format!(r#"(?<![<>&\d])>>?\s*['"]?{FILE}"#), 0),
        Re::new(&format!(r#"\btee\s+(?:-a\s+)?['"]?{FILE}"#), 0),
        Re::new(&format!(r#"\bsed\s+-i\S*\s+(?:-e\s+)?(?:'[^']*'|"[^"]*"|\S+)\s+['"]?{FILE}"#), 0),
    ]
});
pub(super) static HEREDOC: LazyLock<Re> =
    LazyLock::new(|| Re::new(r#"(?P<head><<-?\s*(?P<q>['"]?)(?P<tag>\w+)(?P=q)[^\n]*\n).*?^\s*(?P=tag)\s*$"#, S | M));
pub(super) const PATH: &str = r#"(?:(?:pathlib\.)?Path|open)\(\s*['"](?P<bound>[\w.][\w./-]*\.\w+)['"]"#;
pub(super) static SCRIPT: LazyLock<Re> = LazyLock::new(|| {
    Re::new(
        &[
            format!(
                r#"(?P<bind>\b(?P<name>\w+)\s*=\s*(?:{PATH}\s*\)|['"](?P<literal>[\w./][\w./-]*\.\w+)['"](?!\s*[.\[(])))"#
            ),
            r#"|(?P<direct>(?:pathlib\.)?Path\(\s*['"](?P<written>[\w.][\w./-]*\.\w+)['"]\s*\)\.(?:write_text|write_bytes|open\(\s*['"][wa]))"#.to_string(),
            r#"|(?P<opened>\bopen\(\s*['"](?P<target>[\w.][\w./-]*\.\w+)['"]\s*,\s*['"][wax])"#.to_string(),
            r#"|(?P<via>\b(?P<user>\w+)\.(?:write_text|write_bytes|open\(\s*['"][wa])|\bopen\(\s*(?P<arg>\w+)\s*,\s*['"][wax])"#.to_string(),
        ]
        .concat(),
        0,
    )
});
pub(super) static HELPER: LazyLock<Re> = LazyLock::new(|| Re::new(r"^def (?P<fn>\w+)\((?P<body>.*?)(?=^\S|\Z)", S | M));
pub(super) static WRITES: LazyLock<Re> =
    LazyLock::new(|| Re::new(r#"\.write_(?:text|bytes)\(|\bopen\([^)\n]*['"][wax]|\.open\(\s*['"][wa]"#, 0));

pub(super) fn group<'t>(text: &'t str, c: &Caps, g: usize) -> Option<&'t str> {
    c.get(g).copied().flatten().map(|(a, b)| &text[a..b])
}

pub(super) fn helper_writes(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (gf, gb) = (HELPER.group("fn"), HELPER.group("body"));
    for m in HELPER.captures_all(command) {
        let (Some(f), Some(body)) = (group(command, &m, gf), group(command, &m, gb)) else { continue };
        if WRITES.is_match(body) {
            let pat = format!(r#"(?<![\w.]){f}\(\s*['"]([\w./][\w./-]*\.\w+)['"]"#);
            if let Ok(r) = Re::try_new(&pat, 0) {
                out.extend(r.findall(command).into_iter().map(str::to_string));
            }
        }
    }
    out
}

// A here-document fed to `cat` or `tee`, with the rest of its command line: `cat > f <<'EOF'`, `cat <<EOF >f`,
// `tee f <<EOF`, up to the line that closes it.
pub(super) static HEREDOC_WRITE: LazyLock<Re> = LazyLock::new(|| {
    Re::new(
        r#"^(?P<before>[^\n]*?)<<(?P<dash>-?)\s*(?P<q>['"]?)(?P<tag>\w+)(?P=q)(?P<after>[^\n]*)\n(?P<body>.*?)^[ \t]*(?P=tag)[ \t]*$"#,
        S | M,
    )
});
// Where the simple command fed by a here-document sends it whole: `cat` with its output sent to a file (`>>`
// appends: not a whole write), or `tee` (`-a`, `--append` append).
pub(super) static HEREDOC_TARGET: LazyLock<Re> = LazyLock::new(|| {
    Re::new(
        r#"^\s*(?:cat(?:\s+-)?\s*(?:[^>]*?(?<![>&\d])>(?!>)|>(?!>))|tee(?P<flags>(?:\s+-[-\w]*)*))\s*['"]?(?P<path>[^\s'";|&<>()]+)"#,
        0,
    )
});

/// The file a simple command fed by a here-document writes whole with it, if any. `next` is the command its
/// output is piped to: a bare `cat` piped to `tee f` writes `f`; anything else reads the text and writes its
/// own output.
pub(super) fn heredoc_target(cmd: &str, next: Option<&str>) -> Option<String> {
    let first = cmd.split_whitespace().next()?;
    let cmd = if first == "cat" && cmd.split_whitespace().count() == 1 && next.is_some() { next? } else { cmd };
    let t = HEREDOC_TARGET.search(cmd)?;
    let flags = group(cmd, &t, HEREDOC_TARGET.group("flags")).unwrap_or("");
    if flags.split_whitespace().any(|f| f == "--append" || (!f.starts_with("--") && f.contains('a'))) {
        return None;
    }
    group(cmd, &t, HEREDOC_TARGET.group("path")).map(str::to_string)
}

/// The files a shell command writes whole through a here-document (`cat > f <<'EOF' … EOF`), with the text
/// written. Device paths are left out.
pub fn heredoc_writes(command: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let r = &*HEREDOC_WRITE;
    let (before, dash, after, body) = (r.group("before"), r.group("dash"), r.group("after"), r.group("body"));
    for m in r.captures_all(command) {
        // the simple command the here-document feeds: the end of the line before it and the start after it
        let head = simple_commands(group(command, &m, before).unwrap_or("")).pop().map(|c| c.0).unwrap_or_default();
        let tail = simple_commands(group(command, &m, after).unwrap_or(""));
        let next = tail.get(1).filter(|c| c.1).map(|c| c.0.as_str());
        let cmd = format!("{} {}", head, tail.first().map_or("", |c| c.0.as_str()));
        let Some(path) = heredoc_target(&cmd, next) else { continue };
        let path = path.as_str();
        if path.starts_with("/dev/") || path.starts_with('$') {
            continue;
        }
        let mut text = group(command, &m, body).unwrap_or("").to_string();
        if group(command, &m, dash).is_some_and(|d| d == "-") {
            text = text.split('\n').map(|l| l.trim_start_matches('\t')).collect::<Vec<_>>().join("\n");
        }
        let path = path.strip_prefix("./").unwrap_or(path).to_string();
        match out.iter_mut().find(|(p, _)| *p == path) {
            Some(e) => e.1 = text,
            None => out.push((path, text)),
        }
    }
    out
}

/// The files a shell command writes, as far as its text says (temporary and device paths left out).
pub fn shell_writes(command: &str) -> Vec<String> {
    if command.is_empty() {
        return Vec::new();
    }
    let shell = HEREDOC.sub(command, r"\g<head>");
    let mut found: Vec<String> = Vec::new();
    for pat in SHELL_WRITES.iter() {
        found.extend(pat.findall(&shell).into_iter().map(str::to_string));
    }
    let mut names: Vec<(String, String)> = Vec::new();
    let s = &*SCRIPT;
    let g = |n: &str| s.group(n);
    let (bind, name, bound, literal) = (g("bind"), g("name"), g("bound"), g("literal"));
    let (direct, written, opened, target, user, arg) =
        (g("direct"), g("written"), g("opened"), g("target"), g("user"), g("arg"));
    for m in s.captures_all(command) {
        let get = |i| group(command, &m, i);
        if get(bind).is_some() {
            let v = get(bound).or(get(literal)).unwrap_or("");
            let k = get(name).unwrap_or("");
            match names.iter_mut().find(|(n, _)| n == k) {
                Some(e) => e.1 = v.to_string(),
                None => names.push((k.to_string(), v.to_string())),
            }
        } else if get(direct).is_some() {
            found.push(get(written).unwrap_or("").to_string());
        } else if get(opened).is_some() {
            found.push(get(target).unwrap_or("").to_string());
        } else if let Some(who) = get(user).filter(|u| !u.is_empty()).or(get(arg)) {
            if let Some((_, v)) = names.iter().find(|(n, _)| n == who) {
                found.push(v.clone());
            }
        }
    }
    found.extend(helper_writes(command));
    let mut out: Vec<String> = Vec::new();
    for p in found {
        let p = p.strip_prefix("./").unwrap_or(&p).to_string();
        if !out.contains(&p) && !p.starts_with("/tmp/") && !p.starts_with("/dev/") && !p.starts_with("tmp/") {
            out.push(p);
        }
    }
    out
}

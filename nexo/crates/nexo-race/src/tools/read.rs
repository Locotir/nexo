//! Which files, and which part of them, a read tool or a shell command prints.

use super::*;

/// Arguments that ask a read tool for a part of a file (a line range or a window), whatever the tool
/// calls them.
pub(super) const RANGE_KEYS: [&str; 10] =
    ["offset", "limit", "start_line", "end_line", "line_start", "line_end", "start", "end", "range", "view_range"];

/// Whether a call reads a part of a file: a read tool asked for a range or for one item (`symbol`). The step
/// after it is likely the next part of the same file.
pub fn partial_read(name: &str, args: Option<&Value>) -> bool {
    if classify(name, args).0 != Kind::Read {
        return false;
    }
    args.and_then(Value::as_object)
        .is_some_and(|a| RANGE_KEYS.iter().chain(&["symbol"]).any(|k| a.get(*k).is_some_and(|v| !v.is_null())))
}

/// The lines a read call asks for, from 1 (`u64::MAX`: to the end of the file), whatever the tool calls
/// them: `offset` and `limit` (a first line and a count), a first and a last line, or a `view_range` pair. A
/// call that gives none reads the whole file.
pub fn read_range(args: Option<&Value>) -> (u64, u64) {
    const WHOLE: (u64, u64) = (1, u64::MAX);
    let Some(a) = args.and_then(Value::as_object) else { return WHOLE };
    let line = |v: Option<&Value>| v.and_then(Value::as_i64).filter(|&x| x > 0).map(|x| x as u64);
    let num = |k: &str| line(a.get(k));
    if let Some(Value::Array(v)) = a.get("view_range") {
        let s = line(v.first()).unwrap_or(1);
        return (s, line(v.get(1)).unwrap_or(u64::MAX).max(s));
    }
    if let Some(limit) = num("limit") {
        let s = num("offset").unwrap_or(1);
        return (s, s.saturating_add(limit - 1));
    }
    if let Some(s) = num("offset") {
        return (s, u64::MAX);
    }
    for (first, last) in [("start_line", "end_line"), ("line_start", "line_end"), ("start", "end")] {
        let (s, e) = (num(first), num(last));
        if s.is_some() || e.is_some() {
            let s = s.unwrap_or(1);
            return (s, e.unwrap_or(u64::MAX).max(s));
        }
    }
    WHOLE
}

/// Programs that print a file, a part of it, the lines of it that match or the names of files, as they are on
/// disk.
pub(super) const PRINTERS: [&str; 15] =
    ["cat", "head", "tail", "sed", "nl", "tac", "less", "more", "grep", "egrep", "fgrep", "rg", "ls", "find", "tree"];
/// Programs that, fed by a pipe, keep some of the lines they get.
pub(super) const FILTERS: [&str; 10] = ["cat", "head", "tail", "sed", "nl", "cut", "grep", "egrep", "fgrep", "rg"];
/// Commands that print nothing of a file: moving around, and separators between the files printed.
pub(super) const QUIET: [&str; 4] = ["cd", "echo", "printf", "pwd"];

/// The simple commands of a shell line (split at `;`, `&&`, `||`, `|` and new lines outside quotes), each
/// with whether a pipe feeds it.
pub(super) fn simple_commands(command: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let (mut cur, mut piped, mut quote) = (String::new(), false, None);
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some('\''), _) => cur.push(c),
            (_, '\\') => {
                cur.push(c);
                cur.extend(chars.next());
            }
            (Some(_), _) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            (None, ';' | '\n') => out.push((std::mem::take(&mut cur), std::mem::replace(&mut piped, false))),
            (None, '&') if chars.peek() == Some(&'&') => {
                chars.next();
                out.push((std::mem::take(&mut cur), std::mem::replace(&mut piped, false)));
            }
            (None, '|') => {
                let pipe = chars.next_if_eq(&'|').is_none();
                out.push((std::mem::take(&mut cur), std::mem::replace(&mut piped, pipe)));
            }
            _ => cur.push(c),
        }
    }
    out.push((cur, piped));
    out
}

/// Whether a shell command only prints files, parts of them, the lines of them that match or their names (`cat`,
/// `sed -n`, `head`, `grep`, `ls`, … with `cd` and `echo` between): what comes back is the material itself,
/// as a read or a search tool would return it, and not the output of a process.
pub fn prints_files(command: &str) -> bool {
    let mut prints = false;
    for (cmd, piped) in simple_commands(command) {
        let words: Vec<&str> = cmd.split_whitespace().collect();
        let Some(&first) = words.first() else { continue };
        // an edit in place, or an action on each file found, is not a print
        if (first == "sed" && words.iter().any(|w| w.starts_with("-i") || *w == "--in-place"))
            || (first == "find"
                && words.iter().any(|w| w.starts_with("-exec") || w.starts_with("-ok") || *w == "-delete"))
        {
            return false;
        }
        if (piped && FILTERS.contains(&first)) || (!piped && QUIET.contains(&first)) {
            continue;
        }
        if piped || !PRINTERS.contains(&first) {
            return false;
        }
        prints = true;
    }
    prints
}

/// The words of a simple command as the shell splits them: a quoted run is one word, without its quotes.
pub(super) fn shell_words(cmd: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    for c in cmd.chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => cur.push(c),
            (None, '\'' | '"') => (quote, any) = (Some(c), true),
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}
/// Whether `first` is a program whose file arguments `print_args` can tell.
pub(super) fn is_file_printer(first: &str) -> bool {
    matches!(
        first,
        "cat" | "head" | "tail" | "sed" | "nl" | "tac" | "less" | "more" | "grep" | "egrep" | "fgrep" | "rg"
    )
}

/// The file arguments of one printer command (`words` as the shell splits them, the program first): no
/// option, no option's value and no script or pattern.
pub(super) fn print_args<'a>(words: &[&'a str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let first = words[0];
    // the first bare word of `sed` and of a search is its script or pattern, unless `-e` gave it
    let mut skip = matches!(first, "sed" | "grep" | "egrep" | "fgrep" | "rg") && !words.contains(&"-e");
    let mut value = false;
    for w in &words[1..] {
        if value {
            value = false;
            continue;
        }
        if w.starts_with('-') {
            // `-n 40`, `-e 's/a/b/'`, `-A 3`: an option whose value is the next word
            value = match first {
                "head" | "tail" => matches!(*w, "-n" | "-c"),
                "sed" => matches!(*w, "-e" | "-f"),
                "cat" | "nl" | "tac" | "less" | "more" => false,
                _ => matches!(*w, "-e" | "-f" | "-A" | "-B" | "-C" | "-m" | "-g" | "-t"),
            };
            continue;
        }
        if std::mem::replace(&mut skip, false) {
            continue;
        }
        if !w.is_empty() {
            out.push(*w);
        }
    }
    out
}

/// The files a shell command that only prints files (`prints_files`) prints, as they are on disk: the
/// arguments of `cat`, `head`, `sed -n`, `grep`… that are no option, no option's value and no script or
/// pattern. Empty for any other command, and for what reads a pipe.
pub fn printed_files(command: &str) -> Vec<String> {
    if !prints_files(command) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for (cmd, piped) in simple_commands(command) {
        let words = shell_words(&cmd);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let Some(&first) = words.first() else { continue };
        if piped || !is_file_printer(first) {
            continue;
        }
        for p in print_args(&words) {
            if !out.iter().any(|o| o == p) {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// The files the printing parts of any shell line print (`cat brief.md; cd x && git log -3` gives
/// `brief.md`): each simple command that is a printer and reads no pipe contributes its file arguments, the
/// other parts are skipped. Empty when a part edits in place or runs something on the files found, and when a
/// printer's output is piped into something that is not a filter.
pub fn files_printed_by_parts(command: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut after_printer = false;
    for (cmd, piped) in simple_commands(command) {
        let words = shell_words(&cmd);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let Some(&first) = words.first() else { continue };
        if (first == "sed" && words.iter().any(|w| w.starts_with("-i") || *w == "--in-place"))
            || (first == "find"
                && words.iter().any(|w| w.starts_with("-exec") || w.starts_with("-ok") || *w == "-delete"))
        {
            return Vec::new();
        }
        if piped && after_printer && !FILTERS.contains(&first) {
            return Vec::new();
        }
        if piped {
            // a filter keeps what feeds it a print; the rest is skipped
            continue;
        }
        after_printer = PRINTERS.contains(&first);
        if !is_file_printer(first) {
            continue;
        }
        for p in print_args(&words) {
            if !out.iter().any(|o| o == p) {
                out.push(p.to_string());
            }
        }
    }
    out
}

/// What a read call returns of its file when it asks for a part: the lines it asks for (`None` for the whole file).
pub fn read_part(name: &str, args: Option<&Value>) -> Option<String> {
    if !partial_read(name, args) {
        return None;
    }
    if let Some(item) = args.and_then(|a| a.get("symbol")).and_then(Value::as_str) {
        return Some(format!("the item {item}"));
    }
    Some(match read_range(args) {
        (s, u64::MAX) => format!("from line {s} of a paged read"),
        (s, e) => format!("lines {s}-{e} of a paged read"),
    })
}

/// What one printer command (`words`, the program first) prints of each file: `None` for the whole of it,
/// else the lines it keeps (`head -50`, `tail -n 40`, `sed -n 10,90p`, a search's matches, or just a part).
pub(super) fn print_part(words: &[&str]) -> Option<String> {
    let part = || Some("part of the file".to_string());
    let count = |w: &str| w.parse::<u64>().ok();
    match words[0] {
        "head" | "tail" => {
            // a count, and whether it is `+N` (tail: from line N)
            let num = |w: &str| match w.strip_prefix('+') {
                Some(x) => count(x).map(|n| (n, true)),
                None => count(w).map(|n| (n, false)),
            };
            let mut n = Some((10, false));
            let mut k = 1;
            while k < words.len() {
                let w = words[k];
                let v = if w == "-n" {
                    k += 1;
                    words.get(k).copied().and_then(num)
                } else if let Some(x) = w.strip_prefix("-n") {
                    num(x)
                } else if w.starts_with("-c") || w.starts_with('+') || w.starts_with("--") {
                    return part();
                } else if let Some(x) = w.strip_prefix('-').and_then(count) {
                    Some((x, false))
                } else {
                    k += 1;
                    continue;
                };
                n = v;
                k += 1;
            }
            let Some((n, plus)) = n else { return part() };
            Some(match (words[0], plus) {
                ("head", false) => format!("first {n} lines"),
                ("tail", false) => format!("last {n} lines"),
                ("tail", true) => format!("from line {n}"),
                _ => return part(),
            })
        }
        "sed" => {
            let range = words[1..].iter().find_map(|w| {
                let body = w.strip_suffix('p')?;
                let (a, b) = body.split_once(',').unwrap_or((body, body));
                Some((count(a)?, count(b)?))
            });
            match range {
                Some((a, b)) => Some(format!("lines {a}-{b}")),
                None => part(),
            }
        }
        "grep" | "egrep" | "fgrep" | "rg" => Some("matching lines".to_string()),
        _ => None,
    }
}

/// What a shell line prints of `file`: `None` for the whole file, else which part (see `print_part`). A filter
/// after the print (`| tail -40`) makes it a part.
pub fn shell_part(command: &str, file: &str) -> Option<String> {
    let mut found: Option<Option<String>> = None;
    for (cmd, piped) in simple_commands(command) {
        let words = shell_words(&cmd);
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let Some(&first) = words.first() else { continue };
        if piped {
            if let Some(f) = found.as_mut() {
                f.get_or_insert_with(|| "part of the file".to_string());
            }
        } else if found.is_none() && is_file_printer(first) && print_args(&words).contains(&file) {
            found = Some(print_part(&words));
        }
    }
    found.flatten()
}

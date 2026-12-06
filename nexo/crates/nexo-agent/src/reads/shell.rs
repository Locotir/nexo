use super::*;

/// The first and last line (1-based) of a file of `total` lines that `span` asks for; start > end when none.
pub(super) fn bounds(span: Span, total: usize) -> (usize, usize) {
    match span {
        Span::From(a, b) => (a.max(1), b.unwrap_or(total).min(total)),
        Span::Last(n) => (total.saturating_sub(n) + 1, total),
    }
}

/// One print among the commands of a chained shell command: the file (the directory of the `cd` before it
/// included), the lines, and whether they come numbered (`cat -n`).
#[derive(Debug, PartialEq)]
pub struct Print {
    pub path: PathBuf,
    pub span: Span,
    pub numbered: bool,
}

/// The prints in a command of several parts chained with `;` or `&&`, in order. The command is cut only where
/// those stand outside quotes; anything the scan cannot follow (a newline, a heredoc, a backtick, `$(`,
/// parentheses, braces, `||`, a lone `&`, a backslash outside quotes) gives None, and so does a command with no
/// print in it. The other parts may be anything; only a part that is a plain print (see `shell_print`) counts.
pub fn shell_chain(cmd: &str) -> Option<Vec<Print>> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        match quote {
            Some('\'') => {
                if c == '\n' {
                    return None;
                }
                if c == '\'' {
                    quote = None;
                }
                cur.push(c);
            }
            Some(_) => {
                match c {
                    '"' => quote = None,
                    '\n' | '`' => return None,
                    '$' if it.peek() == Some(&'(') => return None,
                    '\\' => {
                        cur.push(c);
                        match it.next() {
                            Some('\n') | None => return None,
                            Some(n) => cur.push(n),
                        }
                        continue;
                    }
                    _ => {}
                }
                cur.push(c);
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '\n' | '`' | '(' | ')' | '{' | '}' | '\\' => return None,
                '<' if it.peek() == Some(&'<') => return None,
                '|' if it.peek() == Some(&'|') => return None,
                '&' if it.peek() == Some(&'&') => {
                    it.next();
                    parts.push(std::mem::take(&mut cur));
                }
                '&' => return None,
                ';' => parts.push(std::mem::take(&mut cur)),
                _ => cur.push(c),
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    parts.push(cur);
    // a part under a loop, a branch or a comment may never run: its prints cannot be told from the others
    const FLOW: [&str; 15] = [
        "for", "while", "until", "if", "then", "elif", "else", "fi", "do", "done", "case", "esac", "select",
        "function", "!",
    ];
    if parts.iter().any(|p| {
        let first = p.split_whitespace().next();
        first.is_some_and(|w| FLOW.contains(&w) || w.starts_with('#')) || p.contains(" #")
    }) {
        return None;
    }
    // the directory later parts run in; None once a `cd` the scan cannot follow was met
    let mut dir = Some(PathBuf::new());
    let mut prints = Vec::new();
    for part in parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        let w = words(part);
        if w.first().is_some_and(|c| c == "cd") {
            dir = match (w.as_slice(), dir) {
                ([_, d], Some(mut base)) if !d.starts_with(['-', '~']) && !d.contains(['$', '*', '?']) => {
                    base.push(d);
                    Some(base)
                }
                _ => None,
            };
            continue;
        }
        if part.contains(PLAIN_NOT) {
            continue;
        }
        let (Some(dir), Some((file, span, numbered))) = (&dir, print_of(&w)) else { continue };
        prints.push(Print { path: dir.join(file), span, numbered });
    }
    (!prints.is_empty()).then_some(prints)
}

/// The bytes `print` writes from `file` as it is now, as text, without the newline that ends them; None when
/// it prints nothing.
pub(super) fn print_bytes(file: &[u8], print: &Print) -> Option<String> {
    let text = String::from_utf8_lossy(file);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let (start, end) = bounds(print.span, lines.len());
    if start > end {
        return None;
    }
    let mut s = String::new();
    for (i, line) in lines[start - 1..end].iter().enumerate() {
        if print.numbered {
            s.push_str(&format!("{:>6}\t", start + i));
        }
        s.push_str(line);
    }
    if s.ends_with('\n') {
        s.pop();
    }
    (!s.is_empty()).then_some(s)
}

/// Every place `want` stands in `output` as whole lines (it starts a line and a line end or the end of the
/// output follows), one after the other without overlap.
pub(super) fn all_lines(output: &str, want: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(off) = output.get(i..).and_then(|rest| rest.find(want)) {
        let (s, e) = (i + off, i + off + want.len());
        let starts = s == 0 || output.as_bytes()[s - 1] == b'\n';
        let ends = e == output.len() || output[e..].starts_with(['\n', '\r']);
        if starts && ends {
            found.push((s, e));
            i = e;
        } else {
            i = s + output[s..].chars().next().map_or(1, char::len_utf8);
        }
    }
    found
}

/// The file and the lines a shell command prints, when printing them is all it does: `cat [-n] F`,
/// `sed -n 'A,Bp' F` (or `Ap`), `head [-n N | -N] F`, `tail [-n N | -n +N | -N] F`, after
/// `cd D;` or `cd D &&` if any. Pipes, redirections, globs, expansions and other commands: None.
pub fn shell_print(cmd: &str) -> Option<(PathBuf, Span)> {
    if cmd.contains(PLAIN_NOT) {
        return None;
    }
    let flat = cmd.replace("&&", ";");
    if flat.contains('&') {
        return None;
    }
    let segments: Vec<&str> = flat.split(';').map(str::trim).filter(|s| !s.is_empty()).collect();
    let (last, before) = segments.split_last()?;
    let mut dir = PathBuf::new();
    for s in before {
        let words = words(s);
        match words.as_slice() {
            [cd, d] if cd == "cd" => dir.push(d),
            _ => return None,
        }
    }
    let words = words(last);
    let (file, span, _) = print_of(&words)?;
    Some((dir.join(file), span))
}

/// What a command may not hold to be a plain print: pipes, redirections, expansions, globs, groups, escapes.
const PLAIN_NOT: [char; 13] = ['|', '>', '<', '$', '`', '*', '?', '(', ')', '{', '}', '\n', '\\'];

/// The file, the lines and whether they come numbered, of the plain print the `words` of a command make: `cat [-n] F`,
/// `sed -n 'A,Bp' F` (or `Ap`), `head [-n N | -N] F`, `tail [-n N | -n +N | -N] F`.
fn print_of(words: &[String]) -> Option<(&str, Span, bool)> {
    let count = |s: &str| s.parse::<usize>().ok();
    let (file, span, numbered) = match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["cat", f] => (*f, Span::From(1, None), false),
        ["cat", "-n", f] => (*f, Span::From(1, None), true),
        ["sed", "-n", script, f] => {
            let range = script.strip_suffix('p')?;
            let (a, b) = match range.split_once(',') {
                Some((a, b)) => (count(a)?, count(b)?),
                None => (count(range)?, count(range)?),
            };
            (*f, Span::From(a, Some(b)), false)
        }
        ["head", f] => (*f, Span::From(1, Some(10)), false),
        ["head", "-n", n, f] => (*f, Span::From(1, Some(count(n)?)), false),
        ["head", n, f] if n.starts_with('-') => (*f, Span::From(1, Some(count(&n[1..])?)), false),
        ["tail", f] => (*f, Span::Last(10), false),
        ["tail", "-n", n, f] => match n.strip_prefix('+') {
            Some(a) => (*f, Span::From(count(a)?, None), false),
            None => (*f, Span::Last(count(n)?), false),
        },
        ["tail", n, f] if n.starts_with('-') => (*f, Span::Last(count(&n[1..])?), false),
        _ => return None,
    };
    if file.starts_with('-') {
        return None;
    }
    Some((file, span, numbered))
}

/// The words of a simple command, quotes taken off (a quoted word with a space in it: no words).
fn words(s: &str) -> Vec<String> {
    let w: Vec<String> = s.split_whitespace().map(|w| w.trim_matches(['\'', '"']).to_string()).collect();
    if w.iter().any(|w| w.contains(['\'', '"'])) {
        return Vec::new();
    }
    w
}

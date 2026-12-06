//! What a terminal would not show, binary data and overlong lines.

use super::*;

/// The text as a terminal shows it once the process is done: colours and other escape sequences go, and
/// what a carriage return, a backspace or a cursor move redrew (a progress bar, a spinner, a status block
/// drawn again in place) keeps only its last frame. As on a terminal, new text writes over the old one
/// character by character: what a shorter frame does not cover stays, unless a sequence erased it.
pub(super) fn clean(text: &str) -> Cow<'_, str> {
    const EDGE: usize = 500;
    if !text.contains(['\r', '\x1b', '\x08']) {
        return Cow::Borrowed(text);
    }
    let mut rows: Vec<Vec<char>> = vec![Vec::new()];
    let (mut row, mut col) = (0usize, 0usize);
    let mut cs = text.chars().peekable();
    while let Some(c) = cs.next() {
        match c {
            '\n' => {
                row += 1;
                col = 0;
                if rows.len() <= row {
                    rows.push(Vec::new());
                }
            }
            '\r' => col = 0,
            '\x08' => col = col.saturating_sub(1),
            '\x1b' => match cs.peek().copied() {
                Some('[') => {
                    cs.next();
                    // parameters and intermediates, then one final character; anything else (a line break,
                    // text past a cut-off sequence) ends the sequence and is read as itself
                    let mut arg = String::new();
                    let mut end = None;
                    while let Some(&d) = cs.peek() {
                        if !(' '..='~').contains(&d) {
                            break;
                        }
                        cs.next();
                        if ('@'..='~').contains(&d) {
                            end = Some(d);
                            break;
                        }
                        arg.push(d);
                    }
                    // a move stops at a screen edge, as on a terminal: never past `EDGE` rows or columns
                    // (or past the text already there), whatever the number asks
                    let n = arg.split(';').next().and_then(|x| x.parse::<usize>().ok()).map(|n| n.min(EDGE));
                    match end {
                        Some('A') => row = row.saturating_sub(n.unwrap_or(1).max(1)),
                        Some('B') => {
                            row = (row + n.unwrap_or(1).max(1)).min(row.max(rows.len() - 1).max(EDGE));
                            while rows.len() <= row {
                                rows.push(Vec::new());
                            }
                        }
                        Some('C') => col = (col + n.unwrap_or(1).max(1)).min(col.max(rows[row].len()).max(EDGE)),
                        Some('D') => col = col.saturating_sub(n.unwrap_or(1).max(1)),
                        Some('G') => col = n.unwrap_or(1).max(1) - 1,
                        Some('K') => {
                            let line = &mut rows[row];
                            match n.unwrap_or(0) {
                                0 => line.truncate(col),
                                1 => line.iter_mut().take(col + 1).for_each(|x| *x = ' '),
                                _ => line.clear(),
                            }
                        }
                        _ => {}
                    }
                }
                // a two-character sequence (a character set) takes one more
                Some(d) if (' '..='/').contains(&d) => {
                    cs.next();
                    cs.next_if(|&e| e != '\n');
                }
                // an operating system command (a window title, a link) runs to a bell or a string terminator;
                // one cut off ends at the line break, which is read as itself
                Some(']') => {
                    cs.next();
                    while let Some(d) = cs.next_if(|&d| d != '\n') {
                        if d == '\x07' || (d == '\x1b' && cs.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                // any other sequence is one more character (`ESC 7`, `ESC M`); a lone escape is dropped
                Some(d) if (' '..='~').contains(&d) => {
                    cs.next();
                }
                _ => {}
            },
            _ => {
                let line = &mut rows[row];
                if col < line.len() {
                    line[col] = c;
                } else {
                    line.resize(col, ' ');
                    line.push(c);
                }
                col += 1;
            }
        }
    }
    let lines: Vec<String> = rows.into_iter().map(|r| r.into_iter().collect()).collect();
    Cow::Owned(lines.join("\n"))
}

/// A character no text is made of: a control character other than a tab, or the replacement character a
/// decoder puts where bytes were not text.
pub(super) fn is_binary(c: char) -> bool {
    c == '\u{FFFD}' || (c.is_control() && c != '\t')
}

/// The line with its binary data shortened. Always: a run of one such character, as its count (nothing is
/// lost). With `lossy`: a stretch where such characters come with fewer than `BIN_GAP` other characters
/// between them, as its length; the words of text in it (`BIN_GAP` characters or more) stay, as `strings`
/// keeps them.
pub(super) fn binary(line: &str, lossy: bool) -> Cow<'_, str> {
    if !line.chars().any(is_binary) {
        return Cow::Borrowed(line);
    }
    let cs: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < cs.len() {
        if !is_binary(cs[i]) {
            out.push(cs[i]);
            i += 1;
            continue;
        }
        let (mut end, mut count) = (i + 1, 1);
        if lossy {
            let mut k = i + 1;
            while k < cs.len() && k - end < BIN_GAP {
                if is_binary(cs[k]) {
                    end = k + 1;
                    count += 1;
                }
                k += 1;
            }
            if end - i >= BIN_SPAN && count >= BIN_RUN {
                out.push_str(&format!("{MARK}({} chars of binary data)", end - i));
                i = end;
                continue;
            }
            end = i + 1;
        }
        while end < cs.len() && cs[end] == cs[i] {
            end += 1;
        }
        if end - i >= BIN_RUN {
            out.push_str(&format!("{MARK}({}×U+{:04X})", end - i, cs[i] as u32));
        } else {
            out.extend(&cs[i..end]);
        }
        i = end;
    }
    Cow::Owned(out)
}

pub(super) fn long_line(line: &str) -> Cow<'_, str> {
    let n = textops::len(line);
    if n <= MAX_LINE_CHARS {
        return Cow::Borrowed(line);
    }
    let cut = n - LINE_HEAD - LINE_TAIL;
    Cow::Owned(format!("{} … {MARK} +{cut} chars … {}", textops::head(line, LINE_HEAD), textops::tail(line, LINE_TAIL)))
}

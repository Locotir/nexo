//! Word wrapping of styled runs into lines of a given width.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::regions::Cont;

/// Display width of a string.
pub fn width(s: &str) -> usize {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return s.len();
    }
    UnicodeWidthStr::width(s)
}

/// A compact age, rounded down to one unit.
pub fn format_age(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86399 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86400),
    }
}

/// Cuts `s` to at most `w` columns, with an ellipsis when cut.
pub fn truncate(s: &str, w: usize) -> String {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        if s.len() <= w {
            return s.to_string();
        }
        if w == 0 {
            return String::new();
        }
        let mut out = String::with_capacity(w + 2);
        out.push_str(&s[..w - 1]);
        out.push('…');
        return out;
    }
    if width(s) <= w {
        return s.to_string();
    }
    if w == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    for g in s.graphemes(true) {
        let gw = width(g);
        if used + gw > w.saturating_sub(1) {
            break;
        }
        out.push_str(g);
        used += gw;
    }
    out.push('…');
    out
}

/// `spans` cut to at most `max` columns, the cut marked with an ellipsis in the style of the span it falls in.
pub fn clip_spans(spans: Vec<Span<'static>>, max: usize) -> Vec<Span<'static>> {
    if spans.iter().map(|s| width(&s.content)).sum::<usize>() <= max {
        return spans;
    }
    if max == 0 {
        return Vec::new();
    }
    let keep = max - 1;
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let sw = width(&s.content);
        if used + sw <= keep {
            used += sw;
            out.push(s);
            continue;
        }
        let mut cut = String::new();
        for g in s.content.graphemes(true) {
            let gw = width(g);
            if used + gw > keep {
                break;
            }
            cut.push_str(g);
            used += gw;
        }
        cut.push('…');
        out.push(Span::styled(cut, s.style));
        break;
    }
    out
}

/// Whether `c` makes the terminal and the layout disagree on where text sits: control
/// characters (tabs, escapes) and the joiners and selectors that one terminal draws as one
/// cell and another as two. A cell the layout thinks is covered is never redrawn, so text
/// would stay behind on scroll. Zero-width spaces and marks, and the bidirectional overrides that
/// make text read in another order than it is stored ("Trojan Source"), go too.
pub fn unsafe_char(c: char) -> bool {
    c.is_control() && c != '\n'
        || matches!(
            c,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
                | '\u{FE0E}'
                | '\u{FE0F}'
                | '\u{1F3FB}'..='\u{1F3FF}'
                | '\u{E0020}'..='\u{E007F}'
        )
}

/// The regional indicators, two of which draw a flag. The layout counts a flag as two cells, but many terminals
/// draw each letter as a wide glyph of its own: four cells, so the second spills into cells the next frame does
/// not write, and stays on screen there. Drawn cells spell them out as capital letters ("ES"); the text itself
/// (the draft, the transcript) keeps the flag.
fn regional_letter(c: char) -> Option<char> {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c).then(|| char::from(b'A' + (u32::from(c) - 0x1F1E6) as u8))
}

/// The code points whose width moved after the Unicode tables the layout counts with (15.1, the
/// `unicode-width` that ratatui pins) up to Unicode 17: first, last, and the width a terminal on the
/// newer tables draws them at. The I Ching trigrams (U+2630 and the rest) became wide in Unicode 16:
/// a terminal draws two cells where the layout counted one, every later cell of the row lands one
/// column right, the last one wraps onto the next row, and the cells the frame diff never rewrites
/// stay on screen (a doubled letter, a time with a stray digit, old pieces of the scrollbar).
const MOVED: &[(char, char, u8)] = &[
    ('\u{0897}', '\u{0897}', 0),
    ('\u{1715}', '\u{1715}', 0),
    ('\u{1734}', '\u{1734}', 0),
    ('\u{1ACF}', '\u{1ADD}', 0),
    ('\u{1AE0}', '\u{1AEB}', 0),
    ('\u{1B44}', '\u{1B44}', 0),
    ('\u{1BAA}', '\u{1BAA}', 0),
    ('\u{1BF2}', '\u{1BF3}', 0),
    ('\u{2630}', '\u{2637}', 2),
    ('\u{268A}', '\u{268F}', 2),
    ('\u{31E4}', '\u{31E5}', 2),
    ('\u{4DC0}', '\u{4DFF}', 2),
    ('\u{A953}', '\u{A953}', 0),
    ('\u{A9C0}', '\u{A9C0}', 0),
    ('\u{10D69}', '\u{10D6D}', 0),
    ('\u{10EFA}', '\u{10EFC}', 0),
    ('\u{111C0}', '\u{111C0}', 0),
    ('\u{11235}', '\u{11235}', 0),
    ('\u{1134D}', '\u{1134D}', 0),
    ('\u{113B8}', '\u{113B8}', 0),
    ('\u{113BB}', '\u{113C0}', 0),
    ('\u{113C2}', '\u{113C2}', 0),
    ('\u{113C5}', '\u{113C5}', 0),
    ('\u{113C7}', '\u{113C9}', 0),
    ('\u{113CE}', '\u{113D2}', 0),
    ('\u{113E1}', '\u{113E2}', 0),
    ('\u{116B6}', '\u{116B6}', 0),
    ('\u{1171E}', '\u{1171E}', 1),
    ('\u{1193D}', '\u{1193D}', 0),
    ('\u{11A3A}', '\u{11A3A}', 1),
    ('\u{11B60}', '\u{11B60}', 0),
    ('\u{11B62}', '\u{11B64}', 0),
    ('\u{11B66}', '\u{11B66}', 0),
    ('\u{11F41}', '\u{11F41}', 0),
    ('\u{11F5A}', '\u{11F5A}', 0),
    ('\u{1611E}', '\u{16129}', 0),
    ('\u{1612D}', '\u{1612F}', 0),
    ('\u{16FF0}', '\u{16FF1}', 0),
    ('\u{16FF2}', '\u{16FF6}', 2),
    ('\u{187F8}', '\u{187FF}', 2),
    ('\u{18CFF}', '\u{18CFF}', 2),
    ('\u{18D09}', '\u{18D1E}', 2),
    ('\u{18D80}', '\u{18DF2}', 2),
    ('\u{1D166}', '\u{1D166}', 0),
    ('\u{1D16D}', '\u{1D16D}', 0),
    ('\u{1D300}', '\u{1D356}', 2),
    ('\u{1D360}', '\u{1D376}', 2),
    ('\u{1E5EE}', '\u{1E5EF}', 0),
    ('\u{1E6E3}', '\u{1E6E3}', 0),
    ('\u{1E6E6}', '\u{1E6E6}', 0),
    ('\u{1E6EE}', '\u{1E6EF}', 0),
    ('\u{1E6F5}', '\u{1E6F5}', 0),
    ('\u{1F6D8}', '\u{1F6D8}', 2),
    ('\u{1FA89}', '\u{1FA8A}', 2),
    ('\u{1FA8E}', '\u{1FA8F}', 2),
    ('\u{1FABE}', '\u{1FABE}', 2),
    ('\u{1FAC6}', '\u{1FAC6}', 2),
    ('\u{1FAC8}', '\u{1FAC8}', 2),
    ('\u{1FACD}', '\u{1FACD}', 2),
    ('\u{1FADC}', '\u{1FADC}', 2),
    ('\u{1FADF}', '\u{1FADF}', 2),
    ('\u{1FAE9}', '\u{1FAEA}', 2),
    ('\u{1FAEF}', '\u{1FAEF}', 2),
];

/// The width a terminal on newer Unicode tables draws `c` at, when it is not the width the layout counts.
fn moved_width(c: char) -> Option<usize> {
    // ASCII, common punctuation and the box-drawing characters on every frame need no search.
    if c < '\u{0897}' || ('\u{1BF4}'..'\u{2630}').contains(&c) {
        return None;
    }
    let i = MOVED.partition_point(|&(_, last, _)| last < c);
    MOVED.get(i).filter(|&&(first, _, _)| first <= c).map(|&(_, _, w)| usize::from(w))
}

/// `s` with each code point whose width moved (see [`moved_width`]) drawn as what every table
/// counts at the layout's width: a narrow glyph of the same family for one that grew wide, a space
/// for a mark that became zero-width, nothing for one that was zero-width. Flag letters are folded in the same pass.
pub(crate) fn steady(s: &str) -> Option<String> {
    if !s.chars().any(|c| regional_letter(c).is_some() || moved_width(c).is_some()) {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let Some(new_width) = moved_width(c) else {
            out.push(regional_letter(c).unwrap_or(c));
            continue;
        };
        match unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) {
            0 => {}
            1 => out.push(match (c, new_width) {
                (_, 0) => ' ',
                // trigrams, hexagrams and the Tai Xuan Jing tetragrams: stacked lines
                ('\u{2630}'..='\u{2637}' | '\u{4DC0}'..='\u{4DFF}' | '\u{1D300}'..='\u{1D356}', _) => '≡',
                ('\u{268A}'..='\u{268B}', _) => '-',
                ('\u{268C}'..='\u{268F}', _) => '=',
                ('\u{1D360}'..='\u{1D376}', _) => '|',
                _ => '▯',
            }),
            w => out.extend(std::iter::repeat_n(' ', w)),
        }
    }
    Some(out)
}

/// `s` on one line: cleaned, and its line breaks as spaces. For labels and names that a bar or a
/// table draws in a single row.
pub fn one_line(s: &str) -> String {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return s.to_string();
    }
    clean(s).split(['\n', '\r']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `s` with what the terminal would draw differently from the layout taken out: escape
/// sequences (colours from a command's output) dropped, tabs as four spaces, other control
/// characters, emoji joiners, presentation selectors and skin tones dropped.
pub fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    if s.bytes().all(|b| (0x20..0x7f).contains(&b) || b == b'\n') {
        return std::borrow::Cow::Borrowed(s);
    }
    if !s.chars().any(unsafe_char) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\t' => out.push_str("    "),
            // a carriage return writes over the line, as a terminal does: a progress bar shows its last state
            '\r' => {
                if it.peek().is_some_and(|d| *d != '\n') {
                    out.truncate(out.rfind('\n').map_or(0, |i| i + 1));
                }
            }
            '\x1b' => skip_escape(&mut it),
            c if unsafe_char(c) => {}
            c => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

/// The rest of an escape sequence whose ESC was just read: CSI up to its final byte, OSC and
/// other strings up to BEL or ST.
fn skip_escape(it: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match it.next() {
        // CSI: parameters up to a final byte in @..~
        Some('[') => {
            for d in it.by_ref() {
                if ('@'..='~').contains(&d) {
                    break;
                }
            }
        }
        // OSC and other strings: up to BEL or ESC \\
        Some(']' | 'P' | '_' | '^') => {
            while let Some(d) = it.next() {
                if d == '\x07' {
                    break;
                }
                if d == '\x1b' {
                    it.next_if_eq(&'\\');
                    break;
                }
            }
        }
        _ => {}
    }
}

/// `s` with only what a terminal must not receive taken out: escape sequences (CSI, OSC, DCS and
/// the like) and control characters other than '\n' and '\t'. CRLF and a lone CR become '\n'.
/// Tabs, joiners, presentation selectors, skin tones, BOM and bidirectional marks stay: this is
/// text that is sent on, not text that is drawn (see [`clean`] for that).
pub fn strip_escapes(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.chars().any(|c| c == '\x1b' || c == '\r' || (c.is_control() && c != '\n' && c != '\t')) {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                it.next_if_eq(&'\n');
                out.push('\n');
            }
            '\x1b' => skip_escape(&mut it),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Every span of `lines` passed through [`clean`].
pub fn clean_lines(lines: &mut [Line<'static>]) {
    for l in lines {
        for sp in &mut l.spans {
            if let std::borrow::Cow::Owned(t) = clean(&sp.content) {
                sp.content = t.into();
            }
        }
    }
}

struct Wrapper<'a> {
    lines: Vec<Line<'static>>,
    conts: Vec<Cont>,
    cur: Vec<Span<'static>>,
    cur_w: usize,
    max_w: usize,
    rest: &'a [Span<'static>],
    rest_w: usize,
    at_start: bool,
    prefix_len: usize,
}

impl Wrapper<'_> {
    fn limit(&self) -> usize {
        self.max_w.max(self.prefix_len + 1)
    }

    /// A break the layout made: the next row continues this one.
    fn soft(&mut self) {
        let mut gap = 0usize;
        let mut gap_underlined = true;
        'count: for s in self.cur.iter().rev() {
            for c in s.content.chars().rev() {
                if !c.is_whitespace() {
                    break 'count;
                }
                gap += 1;
                gap_underlined &= s.style.add_modifier.contains(ratatui::style::Modifier::UNDERLINED);
            }
        }
        self.newline();
        self.conts.push(Cont {
            line: self.lines.len() as u32,
            gap: gap.min(255) as u8,
            gap_underlined: gap > 0 && gap_underlined,
            deco: self.rest_w as u16,
        });
    }

    fn newline(&mut self) {
        trim_end(&mut self.cur);
        self.lines.push(Line::from(std::mem::take(&mut self.cur)));
        self.cur = self.rest.to_vec();
        self.cur_w = self.rest_w;
        self.prefix_len = self.rest_w;
        self.at_start = true;
    }

    fn word(&mut self, word: &str, style: Style) {
        if word.is_empty() {
            return;
        }
        // the space that ends a word may hang past the edge: only the letters must fit
        let body = word.trim_end_matches(' ');
        let w = width(word);
        let bw = width(body);
        if self.cur_w + bw > self.limit() && !self.at_start {
            self.soft();
        }
        if self.cur_w + bw > self.limit() {
            // wider than a whole line: cut by graphemes
            let mut piece = String::new();
            let mut pw = 0;
            for g in body.graphemes(true) {
                let gw = width(g);
                if self.cur_w + pw + gw > self.limit() && pw > 0 {
                    self.cur.push(Span::styled(std::mem::take(&mut piece), style));
                    self.soft();
                    pw = 0;
                }
                piece.push_str(g);
                pw += gw;
            }
            piece.push_str(&word[body.len()..]);
            pw += w - bw;
            if !piece.is_empty() {
                self.cur.push(Span::styled(piece, style));
                self.cur_w += pw;
            }
            self.at_start = false;
            return;
        }
        self.cur.push(Span::styled(word.to_string(), style));
        self.cur_w += w;
        self.at_start = false;
    }
}

/// Wraps styled runs into lines no wider than `max_w`, breaking at spaces
/// (and inside a word only when the word alone is wider than the line).
/// `first` and `rest` are the prefixes of the first and the following lines.
pub fn wrap_runs(
    runs: &[(String, Style)],
    max_w: usize,
    first: &[Span<'static>],
    rest: &[Span<'static>],
) -> Vec<Line<'static>> {
    wrap_runs_ex(runs, max_w, first, rest).0
}

/// [`wrap_runs`] and the rows that continue the one above (a break the layout made, not the text).
pub fn wrap_runs_ex(
    runs: &[(String, Style)],
    max_w: usize,
    first: &[Span<'static>],
    rest: &[Span<'static>],
) -> (Vec<Line<'static>>, Vec<Cont>) {
    let first_w: usize = first.iter().map(|s| width(&s.content)).sum();
    let rest_w: usize = rest.iter().map(|s| width(&s.content)).sum();
    let mut w = Wrapper {
        lines: Vec::new(),
        conts: Vec::new(),
        cur: first.to_vec(),
        cur_w: first_w,
        max_w,
        rest,
        rest_w,
        at_start: true,
        prefix_len: first_w,
    };
    for (text, style) in runs {
        let mut word = String::new();
        for ch in clean(text).chars() {
            if ch == '\n' {
                w.word(&word, *style);
                word.clear();
                w.newline();
                continue;
            }
            word.push(ch);
            if ch == ' ' {
                w.word(&word, *style);
                word.clear();
            }
        }
        w.word(&word, *style);
    }
    trim_end(&mut w.cur);
    w.lines.push(Line::from(w.cur));
    (w.lines, w.conts)
}

fn trim_end(spans: &mut Vec<Span<'static>>) {
    while let Some(last) = spans.last_mut() {
        let trimmed = last.content.trim_end().to_string();
        if trimmed.is_empty() {
            spans.pop();
        } else {
            last.content = trimmed.into();
            break;
        }
    }
}

/// Plain text wrapped at `max_w` with a prefix on every line.
pub fn wrap_plain(text: &str, max_w: usize, style: Style, prefix: &[Span<'static>]) -> Vec<Line<'static>> {
    wrap_plain_ex(text, max_w, style, prefix).0
}

/// [`wrap_plain`] and its continuation rows.
pub fn wrap_plain_ex(
    text: &str,
    max_w: usize,
    style: Style,
    prefix: &[Span<'static>],
) -> (Vec<Line<'static>>, Vec<Cont>) {
    let mut out = Vec::new();
    let mut conts = Vec::new();
    for raw in text.split('\n') {
        // chip text can hold tabs and marks (it is sent as pasted); the rows draw it clean
        let runs = [(clean(raw).into_owned(), style)];
        let (lines, cs) = wrap_runs_ex(&runs, max_w, prefix, prefix);
        conts.extend(cs.into_iter().map(|c| Cont { line: c.line + out.len() as u32, ..c }));
        out.extend(lines);
    }
    (out, conts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_age_boundaries() {
        for (secs, expected) in
            [(0, "0s"), (59, "59s"), (60, "1m"), (3599, "59m"), (3600, "1h"), (86400, "1d"), (172800, "2d")]
        {
            assert_eq!(format_age(secs), expected);
        }
    }

    #[test]
    fn truncation_respects_small_widths_and_graphemes() {
        for (text, width, expected) in
            [("abc", 0, ""), ("abc", 1, "…"), ("界x", 1, "…"), ("界xy", 2, "…"), ("界xy", 3, "界…"), ("👩‍💻xy", 3, "👩‍💻…")]
        {
            assert_eq!(truncate(text, width), expected);
            assert!(super::width(&truncate(text, width)) <= width);
        }
    }

    #[test]
    fn strip_escapes_keeps_tabs_and_marks_and_drops_csi_and_osc() {
        assert!(matches!(strip_escapes("a\tb 👩\u{200D}💻 ❤\u{FE0F}\nc"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(strip_escapes("a\tb"), "a\tb");
        assert_eq!(
            strip_escapes("👩\u{200D}💻 ❤\u{FE0F} \u{202B}x\u{FEFF}"),
            "👩\u{200D}💻 ❤\u{FE0F} \u{202B}x\u{FEFF}"
        );
        assert_eq!(strip_escapes("\x1b[31mred\x1b[0m\tok"), "red\tok");
        assert_eq!(strip_escapes("\x1b]8;;http://x\x07link\x1b]8;;\x1b\\"), "link");
        assert_eq!(strip_escapes("a\x07b\x00c\x7fd"), "abcd");
        assert_eq!(strip_escapes("a\r\nb\rc\n"), "a\nb\nc\n");
    }

    #[test]
    fn a_moved_code_point_keeps_the_layouts_width_under_every_table() {
        use unicode_width::UnicodeWidthChar;
        assert_eq!(moved_width('\u{2630}'), Some(2), "Unicode 16 draws the trigram wide");
        assert_eq!(moved_width('\u{2261}'), None);
        assert_eq!(moved_width('a'), None);
        assert!(MOVED.windows(2).all(|p| p[0].1 < p[1].0) && MOVED.iter().all(|r| r.0 <= r.1), "sorted, disjoint");
        assert_eq!(steady("\u{2630} Plan 8/13").as_deref(), Some("≡ Plan 8/13"));
        assert_eq!(steady("plain ─ text"), None);
        for &(first, last, _) in MOVED {
            for c in (first..=last).filter(|c| UnicodeWidthChar::width(*c).is_some()) {
                let t = steady(&c.to_string()).unwrap();
                assert_eq!(width(&t), UnicodeWidthChar::width(c).unwrap(), "{c:?} keeps the layout's width");
                assert!(t.chars().all(|d| moved_width(d).is_none()), "{c:?} becomes {t:?}, a glyph that did not move");
            }
        }
    }

    /// Every glyph the interface draws itself is as wide under the layout's tables as under a
    /// terminal on Unicode 16 or 17: a trigram once shifted every row that showed the plan.
    #[test]
    fn no_glyph_in_the_source_changed_width_after_unicode_15() {
        fn walk(dir: &std::path::Path, bad: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, bad);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap();
                    for (i, line) in text.lines().enumerate() {
                        for c in line.chars().filter(|c| moved_width(*c).is_some()) {
                            bad.push(format!("{}:{} {c:?}", p.display(), i + 1));
                        }
                    }
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut bad = Vec::new();
        walk(&root.join("src"), &mut bad);
        walk(&root.join("tests"), &mut bad);
        assert!(bad.is_empty(), "glyphs a newer terminal draws at another width: {bad:#?}");
    }

    #[test]
    fn clean_takes_out_what_the_terminal_draws_differently() {
        assert!(matches!(clean("plain · text ─"), std::borrow::Cow::Borrowed(_)));
        assert_eq!(clean("a\tb"), "a    b");
        assert_eq!(clean("\x1b[31mred\x1b[0m ok"), "red ok");
        assert_eq!(clean("\x1b]8;;http://x\x07link\x1b]8;;\x1b\\"), "link");
        assert_eq!(clean("50%\r100%"), "100%", "a carriage return writes over the line");
        assert_eq!(clean("a\nb 50%\rb 100%\r\nc"), "a\nb 100%\nc");
        assert_eq!(clean("⚠\u{FE0F} x"), "⚠ x");
        assert_eq!(width(&clean("👨\u{200D}👩")), 4, "one cell pair per emoji, as every terminal draws them");
        assert_eq!(clean("👍\u{1F3FD}"), "👍");
        let mut ls = vec![Line::from(vec![Span::raw("\tx"), Span::raw("y")])];
        clean_lines(&mut ls);
        assert_eq!(text(&ls[0]), "    xy");
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.to_string()).collect()
    }

    #[test]
    fn wraps_at_spaces_and_cuts_long_words() {
        let runs = [("one two three four".to_string(), Style::default())];
        let lines = wrap_runs(&runs, 9, &[], &[]);
        let t: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(t, vec!["one two", "three", "four"]);
        let runs = [("abcdefghijkl".to_string(), Style::default())];
        let lines = wrap_runs(&runs, 5, &[], &[]);
        let t: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(t, vec!["abcde", "fghij", "kl"]);
    }

    #[test]
    fn a_word_that_ends_exactly_at_the_edge_stays_on_the_line() {
        let runs = [("aaaa bbbb cc".to_string(), Style::default())];
        let t: Vec<String> = wrap_runs(&runs, 9, &[], &[]).iter().map(text).collect();
        assert_eq!(t, vec!["aaaa bbbb", "cc"]);
        let t: Vec<String> = wrap_runs(&runs, 4, &[], &[]).iter().map(text).collect();
        assert_eq!(t, vec!["aaaa", "bbbb", "cc"]);
    }

    #[test]
    fn keeps_prefixes_and_newlines() {
        let runs = [("a\nb c".to_string(), Style::default())];
        let p = [Span::raw("> ")];
        let lines = wrap_runs(&runs, 20, &p, &p);
        let t: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(t, vec!["> a", "> b c"]);
        assert_eq!(truncate("hello world", 6), "hello…");
        let lines = wrap_plain("", 10, Style::default(), &[]);
        assert_eq!(lines.len(), 1);
    }
}

#[cfg(test)]
mod cont_tests {
    use super::*;

    #[test]
    fn trimmed_gap_underline_comes_from_spaces_not_neighbouring_labels() {
        use ratatui::style::Modifier;
        let plain = Style::default();
        let underlined = plain.add_modifier(Modifier::UNDERLINED);
        for (spaces, expected) in [
            (vec![("  ".to_string(), underlined)], true),
            (vec![("  ".to_string(), plain)], false),
            (vec![(" ".to_string(), underlined), (" ".to_string(), plain)], false),
            (vec![(" ".to_string(), plain), (" ".to_string(), underlined)], false),
        ] {
            let mut runs = vec![("漢🙂".to_string(), underlined)];
            runs.extend(spaces);
            runs.push(("next".to_string(), underlined));
            let (lines, conts) = wrap_runs_ex(&runs, 6, &[], &[]);
            assert_eq!(lines.len(), 2);
            assert_eq!(conts, vec![Cont { line: 1, gap: 2, gap_underlined: expected, deco: 0 }]);
        }
    }

    #[test]
    fn marks_the_rows_the_layout_wrapped_and_the_spaces_it_trimmed() {
        let runs = [("one  two three".to_string(), Style::default())];
        let (lines, conts) = wrap_runs_ex(&runs, 7, &[], &[Span::raw("  ")]);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            conts,
            vec![
                Cont { line: 1, gap: 2, gap_underlined: false, deco: 2 },
                Cont { line: 2, gap: 1, gap_underlined: false, deco: 2 }
            ]
        );
        let runs = [("abcdefghij".to_string(), Style::default())];
        let (_, conts) = wrap_runs_ex(&runs, 5, &[], &[]);
        assert_eq!(conts, vec![Cont { line: 1, gap: 0, gap_underlined: false, deco: 0 }]);
        let (lines, conts) = wrap_plain_ex("a\nb c d e", 3, Style::default(), &[]);
        assert_eq!(lines.len(), 3);
        assert!(conts.iter().all(|c| c.line >= 2), "a hard newline is not a wrap");
    }
}

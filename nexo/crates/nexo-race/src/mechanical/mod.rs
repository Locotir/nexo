//! Deterministic, model-free shrinking of tool output text (`squeeze`).

use std::borrow::Cow;
use std::cell::OnceCell;
use std::sync::LazyLock;

use crate::textops::{self, Re, I};

mod clean;
mod fold;
#[cfg(test)]
mod tests;

use clean::*;
use fold::*;

pub const MARK: &str = "[curator]";

static MASKS: LazyLock<Vec<(Re, &'static str)>> = LazyLock::new(|| {
    vec![
        (Re::new(r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b", I), "<uuid>"),
        (Re::new(r"\b\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?(?:Z|[+-]\d{2}:?\d{2})?\b", 0), "<ts>"),
        (Re::new(r"\b\d{2}:\d{2}:\d{2}(?:[.,]\d+)?\b", 0), "<time>"),
        (Re::new(r"\b0x[0-9a-f]+\b", I), "<hex>"),
        (Re::new(r"\b(?=[0-9a-f]*\d)(?=[0-9a-f]*[a-f])[0-9a-f]{7,}\b", I), "<hex>"),
        (Re::new(r"\d+(?:\.\d+)?", 0), "0"),
    ]
});
static PATH_LINE: LazyLock<Re> =
    LazyLock::new(|| Re::new(r"^(\.{0,2}/)?[\w.@+-]+(/[\w.@+-]+)+/?$|^[\w.@+-]+\.[\w]+$", 0));
static GREP_LINE: LazyLock<Re> =
    LazyLock::new(|| Re::new(r"^((?:\.{0,2}/)?[\w.@+-]+(?:/[\w.@+-]+)*\.[\w]+):(\d+)([:-])(.*)$", 0));
static DECIMAL: LazyLock<Re> = LazyLock::new(|| Re::new(r"\d+(?:\.\d+)?", 0));
/// A part of a line that changes from one line of a log to the next: a word with a digit in it (a counter, a
/// number, a hash, a name with a number).
static VARIABLE: LazyLock<Re> = LazyLock::new(|| Re::new(r"\w*\d\w*", 0));
static NUMLIKE: LazyLock<Re> = LazyLock::new(|| Re::new(r"^[\d:.,%+\-/\[\]()]+$", 0));
/// "  12\t", "12→", "12: " prefixes of file viewers
pub static LINENO: LazyLock<Re> = LazyLock::new(|| Re::new(r"^\s*\d+(?:\t|→|:\s|\s\|\s)", 0));

const MAX_PERIOD: usize = 8;
const IDENTICAL_RUN: usize = 4;
const SIMILAR_RUN: usize = 6;
const SIMILAR_HEAD: usize = 2;
const SIMILAR_TAIL: usize = 1;
const BLOCK_REPEATS: usize = 3;
const MAX_LINE_CHARS: usize = 2000;
const LINE_HEAD: usize = 600;
const LINE_TAIL: usize = 200;
const MIN_SAVING: usize = 200;
const SHAPE_RUN: usize = 200;
const SHAPE_HEAD: usize = 60;
const SHAPE_TAIL: usize = 20;
/// Binary data: a run of one character this long goes as its count; a stretch this long (`BIN_SPAN`) with
/// fewer than `BIN_GAP` text characters between its binary ones goes as its length (lossy only).
const BIN_RUN: usize = 16;
const BIN_SPAN: usize = 32;
const BIN_GAP: usize = 4;
/// The words of its first copy a pointer to a repeated line quotes.
const QUOTE: usize = 40;

/// The line with its variable parts masked.
fn template(line: &str) -> String {
    let mut t = textops::strip(line).to_string();
    for (pat, rep) in MASKS.iter() {
        if let Cow::Owned(s) = pat.sub(&t, rep) {
            t = s;
        }
    }
    t
}

/// The decimal numbers of a line, once its identifiers (uuids, timestamps, hex) are masked.
fn numbers(line: &str) -> Vec<f64> {
    let mut t = textops::strip(line).to_string();
    for (pat, rep) in MASKS.iter().take(MASKS.len() - 1) {
        if let Cow::Owned(s) = pat.sub(&t, rep) {
            t = s;
        }
    }
    DECIMAL.find_all(&t).iter().filter_map(|&(a, b)| t[a..b].parse().ok()).collect()
}

/// A number in hex as a dump writes one, on its own as a token: `0x…`, or four hex digits or more, maybe
/// before a colon or a comma.
static HEX_NUMBER: LazyLock<Re> = LazyLock::new(|| Re::new(r"^(?:0x[0-9a-f]+|[0-9a-f]{4,})[:,]?$", I));

/// Whether `line` is a row of a memory or hex dump, as `x/8xg`, `od -x` or `xxd -g 4` print one: an address
/// and the values at it, two or more numbers in hex that make at least half of its tokens.
fn dump_row(line: &str) -> bool {
    let tokens: Vec<&str> = textops::split_ws(line).collect();
    let hex = tokens.iter().filter(|t| HEX_NUMBER.is_match(t)).count();
    hex >= 2 && 2 * hex >= tokens.len()
}

/// The numbers of a row of a dump: its address and the values at it, read as hex.
fn hex_numbers(line: &str) -> Vec<f64> {
    textops::split_ws(line)
        .filter(|t| HEX_NUMBER.is_match(t))
        .filter_map(|t| {
            let t = t.trim_end_matches([':', ',']);
            let h = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
            u128::from_str_radix(h, 16).ok().map(|v| v as f64)
        })
        .collect()
}

/// What `is_data` reads of each line of a text, read once per line: `best_run` weighs the run that starts at
/// every line, so the rows of a table of n lines would otherwise have their numbers read about n²/2 times.
struct Rows<'a> {
    lines: &'a [String],
    dump: Vec<OnceCell<bool>>,
    decimal: Vec<OnceCell<Vec<f64>>>,
    hex: Vec<OnceCell<Vec<f64>>>,
}

#[cfg(test)]
thread_local! {
    /// The lines whose numbers `Rows` read on this thread, for the tests that bound the work.
    static NUMBER_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> Rows<'a> {
    fn new(lines: &'a [String]) -> Rows<'a> {
        fn cells<T>(n: usize) -> Vec<OnceCell<T>> {
            (0..n).map(|_| OnceCell::new()).collect()
        }
        let n = lines.len();
        Rows { lines, dump: cells(n), decimal: cells(n), hex: cells(n) }
    }

    fn dump_row(&self, j: usize) -> bool {
        *self.dump[j].get_or_init(|| dump_row(&self.lines[j]))
    }

    /// The numbers of line `j`: its words in hex when the run is a dump's (`dump_row`), else its decimals.
    fn numbers(&self, j: usize, dump: bool) -> &[f64] {
        let read = || {
            #[cfg(test)]
            NUMBER_READS.with(|n| n.set(n.get() + 1));
            if dump {
                hex_numbers(&self.lines[j])
            } else {
                numbers(&self.lines[j])
            }
        };
        if dump {
            self.hex[j].get_or_init(read)
        } else {
            self.decimal[j].get_or_init(read)
        }
    }
}

/// Whether the `r` repeats of the `period`-line block at `i` carry measurements: a number that is neither the
/// same in every repeat nor a counter (the same step each time). Lines that differ only in a counter, a
/// timestamp or an address are a log and fold; lines whose numbers wander are a table, and the numbers are
/// what the model asked for. In a log a word in hex is an id and is masked; in the rows of a memory or hex
/// dump (`dump_row`) the words in hex are the values asked for, and are the numbers weighed: rows that differ
/// in them stay, rows of the same values (padding) fold.
fn is_data(rows_of: &Rows, i: usize, period: usize, r: usize) -> bool {
    let dump = (i..i + period * r).all(|j| rows_of.dump_row(j));
    for k in 0..period {
        let rows: Vec<&[f64]> = (0..r).map(|q| rows_of.numbers(i + k + q * period, dump)).collect();
        let width = rows[0].len();
        if rows.iter().any(|row| row.len() != width) {
            return true;
        }
        let wanders = |f: usize| {
            let step = rows[1][f] - rows[0][f];
            (2..r).any(|q| (rows[q][f] - rows[q - 1][f] - step).abs() > 1e-9)
        };
        if (0..width).any(wanders) {
            return true;
        }
    }
    false
}

/// Whether the `r` repeats of the `period`-line block at `i` are the same lines, not only the same form.
fn same_blocks(lines: &[String], i: usize, period: usize, r: usize) -> bool {
    (1..r).all(|q| lines[i + q * period..i + (q + 1) * period] == lines[i..i + period])
}

/// A shrunk version of `text` (or `text` itself when the saving is negligible). With `lossy` (when the
/// whole output can be had back) lines that only share a form fold too, binary data and long lines are cut
/// short; without it only folds that lose nothing are made: repeats of the same lines go as their count or
/// as a pointer to their first copy, and what a terminal would not show (escape sequences, redrawn frames).
pub fn squeeze(text: &str, lossy: bool) -> Cow<'_, str> {
    let n = textops::len(text);
    if text.is_empty() || n < MIN_SAVING {
        return Cow::Borrowed(text);
    }
    let cleaned = clean(text);
    let lines: Vec<String> = cleaned
        .split('\n')
        .map(|l| {
            let l = binary(l, lossy);
            if lossy {
                long_line(&l).into_owned()
            } else {
                l.into_owned()
            }
        })
        .collect();
    let lines = group_grep(lines);
    let lines = group_paths(lines);
    let mut lines = collapse(lines, lossy);
    if lossy {
        lines = clip_shape_runs(lines);
    }
    let lines = repeats(lines);
    let result = lines.join("\n");
    if n >= textops::len(&result) + MIN_SAVING {
        Cow::Owned(result)
    } else {
        Cow::Borrowed(text)
    }
}

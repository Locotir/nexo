//! Tokens of an expression and the look-behind that tells a cast from a parenthesised value.

use super::is_type_word;
use crate::{fail, Result};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Tok {
    Num(u64),
    Id(String),
    Op(&'static str),
    /// Text in double quotes, its escapes worked out (`\n`, `\t`, `\0`, `\\`, `\"`, `\xNN`).
    Str(Vec<u8>),
}

const OPS: [&str; 27] = [
    "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "<", ">", "(",
    ")", "[", "]", ",", "?", "=",
];

pub(super) fn lex(s: &str) -> Result<Vec<Tok>> {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let st = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            let t: String = b[st..i].iter().collect();
            // `0x59dUL`, `8ll`: the C suffixes carry no value
            let digits = t.trim_end_matches(['u', 'U', 'l', 'L']);
            match nexo_bin::parse_number(digits) {
                Ok(n) => out.push(Tok::Num(n as u64)),
                Err(_) => return fail(format!("{t:?} is not a number")),
            }
        } else if c == '\'' && i + 2 < b.len() && b[i + 2] == '\'' {
            out.push(Tok::Num(b[i + 1] as u64));
            i += 3;
        } else if c == '"' {
            let (text, next) = string_at(&b, i + 1)?;
            out.push(Tok::Str(text));
            i = next;
        } else if c.is_alphabetic() || matches!(c, '_' | '$' | '.' | '@' | ':') {
            let st = i;
            i += 1;
            while i < b.len()
                && (b[i].is_alphanumeric()
                    || matches!(b[i], '_' | '.' | '@' | '$' | ':')
                    || (b[i] == '!' && b.get(i + 1).is_some_and(|c| c.is_alphabetic())))
            {
                i += 1;
            }
            out.push(Tok::Id(b[st..i].iter().collect()));
        } else if let Some(op) = OPS.iter().find(|o| b[i..].iter().take(o.len()).collect::<String>() == **o) {
            out.push(Tok::Op(op));
            i += op.len();
        } else {
            return fail(format!("unexpected {c:?} in the expression"));
        }
    }
    Ok(out)
}

/// The bytes of a string whose text starts at `from` (after its `"`), and the index after its closing `"`.
fn string_at(b: &[char], from: usize) -> Result<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        i += 1;
        match c {
            '"' => return Ok((out, i)),
            '\\' => {
                let Some(&e) = b.get(i) else { break };
                i += 1;
                match e {
                    'n' => out.push(b'\n'),
                    't' => out.push(b'\t'),
                    'r' => out.push(b'\r'),
                    '0' => out.push(0),
                    'x' => {
                        let hex: String = b[i..].iter().take(2).take_while(|c| c.is_ascii_hexdigit()).collect();
                        let Ok(v) = u8::from_str_radix(&hex, 16) else {
                            return fail("`\\x` in a string needs one or two hex digits");
                        };
                        out.push(v);
                        i += hex.len();
                    }
                    other => {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                    }
                }
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    fail("a string has no closing `\"`")
}

/// The `)` at `close` ends a C type in parentheses: what is between it and its `(` is type words and `*` only.
pub(super) fn is_cast_before(t: &[Tok], close: usize) -> bool {
    let mut depth = 0usize;
    let mut j = close;
    loop {
        match &t[j] {
            Tok::Op(")") => depth += 1,
            Tok::Op("(") => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
        if j == 0 {
            return false;
        }
        j -= 1;
    }
    let inner = &t[j + 1..close];
    inner.iter().any(|x| matches!(x, Tok::Id(n) if is_type_word(n)))
        && inner.iter().all(|x| matches!(x, Tok::Op("*")) || matches!(x, Tok::Id(n) if is_type_word(n)))
}

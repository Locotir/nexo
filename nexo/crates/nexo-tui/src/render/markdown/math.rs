//! LaTeX-to-Unicode mathematical typesetter for inline `$...$`, display `$$...$$`, and
//! fenced `math` / `latex` blocks. Converts common TeX commands, Greek letters, operators,
//! blackboard-bold sets, superscripts, subscripts, and fractions into crisp terminal Unicode
//! without external dependencies.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::render::wrap::{truncate, width};
use crate::theme::Theme;

/// True when the content between `$...$` genuinely looks like mathematics rather than a
/// prose span caught between two currency values (e.g. `$1.00 and $5.00`).
pub fn looks_like_math(src: &str) -> bool {
    let s = src.trim();
    if s.is_empty() {
        return false;
    }
    // Reject obvious currency / prose spans: starts with a digit followed by whitespace + words.
    let first = s.chars().next().unwrap_or(' ');
    if first.is_ascii_digit() && s.contains(' ') {
        let has_math_sig = s.contains('\\')
            || s.contains('^')
            || s.contains('_')
            || s.contains('=')
            || s.contains('<')
            || s.contains('>')
            || s.contains('+')
            || s.contains('*');
        if !has_math_sig {
            return false;
        }
    }
    // Plain words without any math syntax (e.g. "5 and") are not math.
    if s.contains('\\')
        || s.contains('^')
        || s.contains('_')
        || s.contains('=')
        || s.contains('<')
        || s.contains('>')
        || s.contains('+')
        || s.contains('{')
        || s.contains('}')
    {
        return true;
    }
    // Single-letter or short mathematical variable/expression like `x`, `n`, `O(n)`, `f(x)`, `a - b`, `1/2`.
    let words: Vec<&str> = s.split_whitespace().collect();
    if words.len() == 1 {
        let w = words[0];
        let is_money_only = w.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '%' | 'k' | 'M' | 'B'));
        return !is_money_only;
    }
    s.chars().any(|c| matches!(c, '+' | '-' | '*' | '/' | '=' | '<' | '>' | '(' | ')'))
        && words.iter().filter(|w| w.len() >= 4 && w.chars().all(|c| c.is_ascii_alphabetic())).count() <= 1
}

/// Converts a LaTeX expression into readable inline Unicode.
pub fn inline_tex(src: &str) -> String {
    let chars: Vec<char> = src.trim().chars().collect();
    let mut i = 0;
    let mut out = String::with_capacity(src.len());
    parse_seq(&chars, &mut i, None, &mut out);
    normalize_spaces(&out)
}

/// Renders a display math block (`$$...$$` or ```` ```math ````) into styled terminal lines,
/// using 3-line stacked fractions for top-level `\frac{a}{b}` when the width permits.
pub fn render_display(src: &str, max_w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let max_w = max_w.max(8);
    let math_style =
        if theme.mono { Style::default().add_modifier(Modifier::BOLD) } else { Style::default().fg(theme.strong) };
    let op_style = if theme.mono { Style::default() } else { theme.style(theme.accent2) };
    let mut out = Vec::new();
    for raw_line in src.trim().split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            out.push(Line::default());
            continue;
        }
        // Check for a clean single-expression stacked fraction like `y = \frac{a + b}{c}` or `\frac{a}{b}`.
        if let Some(stacked) = try_stacked_fraction(trimmed, max_w, math_style, op_style) {
            out.extend(stacked);
            continue;
        }
        let converted = inline_tex(trimmed);
        for chunk in wrap_math(&converted, max_w) {
            out.push(style_math_line(&chunk, math_style, op_style));
        }
    }
    if out.is_empty() {
        out.push(Line::default());
    }
    out
}

/// Styles a single Unicode math line so operators and Greek/math symbols take a refined accent
/// while variables and numbers stay crisp porcelain.
pub fn style_math_line(text: &str, base: Style, op: Style) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur = String::new();
    let mut cur_op = false;
    for ch in text.chars() {
        let is_op = is_math_accent_char(ch);
        if !cur.is_empty() && is_op != cur_op {
            spans.push(Span::styled(std::mem::take(&mut cur), if cur_op { op } else { base }));
        }
        cur_op = is_op;
        cur.push(ch);
    }
    if !cur.is_empty() {
        spans.push(Span::styled(cur, if cur_op { op } else { base }));
    }
    Line::from(spans)
}

fn is_math_accent_char(c: char) -> bool {
    matches!(
        c,
        '∑' | '∏'
            | '∫'
            | '∬'
            | '∮'
            | '√'
            | '∞'
            | '∂'
            | '∇'
            | '∀'
            | '∃'
            | '∈'
            | '∉'
            | '⊂'
            | '⊆'
            | '∪'
            | '∩'
            | '∅'
            | '→'
            | '←'
            | '↔'
            | '⇒'
            | '⇐'
            | '⇔'
            | '↦'
            | '≤'
            | '≥'
            | '≠'
            | '≈'
            | '≡'
            | '∝'
            | '±'
            | '∓'
            | '×'
            | '÷'
            | '·'
            | '∘'
            | '⊗'
            | '⊕'
            | '∧'
            | '∨'
            | '¬'
            | '─'
    )
}

fn try_stacked_fraction(line: &str, max_w: usize, base: Style, op: Style) -> Option<Vec<Line<'static>>> {
    let idx = line.find("\\frac")?;
    let after = &line[idx + 5..];
    let chars: Vec<char> = after.chars().collect();
    let mut pos = 0;
    let num_raw = read_group_raw(&chars, &mut pos)?;
    let den_raw = read_group_raw(&chars, &mut pos)?;
    let tail_raw: String = chars[pos..].iter().collect();
    // Only stack when neither numerator nor denominator contains nested \frac.
    if num_raw.contains("\\frac") || den_raw.contains("\\frac") {
        return None;
    }
    let lhs = inline_tex(&line[..idx]);
    let rhs = inline_tex(&tail_raw);
    let num = inline_tex(&num_raw);
    let den = inline_tex(&den_raw);
    let bar_w = width(&num).max(width(&den)).max(1) + 2;
    let lhs_prefix = if lhs.is_empty() { String::new() } else { format!("{lhs} ") };
    let rhs_suffix = if rhs.is_empty() { String::new() } else { format!(" {rhs}") };
    let total_w = width(&lhs_prefix) + bar_w + width(&rhs_suffix);
    if total_w > max_w {
        return None;
    }
    let pad_left = " ".repeat(width(&lhs_prefix));
    let num_l = (bar_w.saturating_sub(width(&num))) / 2;
    let den_l = (bar_w.saturating_sub(width(&den))) / 2;
    let top = format!("{pad_left}{}{num}", " ".repeat(num_l));
    let mut mid_spans = Vec::new();
    if !lhs_prefix.is_empty() {
        mid_spans.extend(style_math_line(&lhs_prefix, base, op).spans);
    }
    mid_spans.push(Span::styled("─".repeat(bar_w), op));
    if !rhs_suffix.is_empty() {
        mid_spans.extend(style_math_line(&rhs_suffix, base, op).spans);
    }
    let bot = format!("{pad_left}{}{den}", " ".repeat(den_l));
    Some(vec![style_math_line(&top, base, op), Line::from(mid_spans), style_math_line(&bot, base, op)])
}

fn wrap_math(s: &str, max_w: usize) -> Vec<String> {
    if width(s) <= max_w {
        return vec![s.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if cur.is_empty() {
            cur = if width(word) > max_w { truncate(word, max_w) } else { word.to_string() };
        } else if width(&cur) + 1 + width(word) <= max_w {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::replace(
                &mut cur,
                if width(word) > max_w { truncate(word, max_w) } else { word.to_string() },
            ));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn skip_ws(chars: &[char], i: &mut usize) {
    while *i < chars.len() && chars[*i].is_whitespace() {
        *i += 1;
    }
}

fn read_group_raw(chars: &[char], i: &mut usize) -> Option<String> {
    skip_ws(chars, i);
    if *i >= chars.len() {
        return None;
    }
    if chars[*i] == '{' {
        *i += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while *i < chars.len() {
            let c = chars[*i];
            *i += 1;
            if c == '{' {
                depth += 1;
                out.push(c);
            } else if c == '}' {
                depth -= 1;
                if depth == 0 {
                    return Some(out);
                }
                out.push(c);
            } else {
                out.push(c);
            }
        }
        Some(out)
    } else if chars[*i] == '\\' {
        let start = *i;
        *i += 1;
        while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
            *i += 1;
        }
        if *i == start + 1 && *i < chars.len() {
            *i += 1;
        }
        Some(chars[start..*i].iter().collect())
    } else {
        let c = chars[*i];
        *i += 1;
        Some(c.to_string())
    }
}

fn parse_seq(chars: &[char], i: &mut usize, stop: Option<char>, out: &mut String) {
    while *i < chars.len() {
        let c = chars[*i];
        if Some(c) == stop {
            *i += 1;
            return;
        }
        match c {
            '\\' => {
                *i += 1;
                if *i >= chars.len() {
                    break;
                }
                let next = chars[*i];
                if !next.is_ascii_alphabetic() {
                    *i += 1;
                    match next {
                        '{' | '}' | '%' | '$' | '_' | '#' | '&' => out.push(next),
                        ',' | ';' | ':' | ' ' => out.push(' '),
                        '!' => {}
                        '\\' => out.push_str("  "),
                        '|' => out.push('‖'),
                        _ => out.push(next),
                    }
                    continue;
                }
                let start = *i;
                while *i < chars.len() && chars[*i].is_ascii_alphabetic() {
                    *i += 1;
                }
                let cmd: String = chars[start..*i].iter().collect();
                handle_cmd(&cmd, chars, i, out);
            }
            '^' => {
                *i += 1;
                if let Some(arg) = read_group_raw(chars, i) {
                    let rendered = inline_tex(&arg);
                    if let Some(sup) = to_superscript(&rendered) {
                        out.push_str(&sup);
                    } else if rendered.chars().count() == 1 {
                        out.push('^');
                        out.push_str(&rendered);
                    } else {
                        out.push_str("^(");
                        out.push_str(&rendered);
                        out.push(')');
                    }
                }
            }
            '_' => {
                *i += 1;
                if let Some(arg) = read_group_raw(chars, i) {
                    let rendered = inline_tex(&arg);
                    if let Some(sub) = to_subscript(&rendered) {
                        out.push_str(&sub);
                    } else if rendered.chars().count() == 1 {
                        out.push('_');
                        out.push_str(&rendered);
                    } else {
                        out.push_str("_(");
                        out.push_str(&rendered);
                        out.push(')');
                    }
                }
            }
            '{' => {
                *i += 1;
                parse_seq(chars, i, Some('}'), out);
            }
            '}' => {
                *i += 1;
            }
            '~' => {
                *i += 1;
                out.push(' ');
            }
            _ => {
                *i += 1;
                out.push(c);
            }
        }
    }
}

fn handle_cmd(cmd: &str, chars: &[char], i: &mut usize, out: &mut String) {
    match cmd {
        "frac" | "dfrac" | "tfrac" => {
            let num = read_group_raw(chars, i).map(|g| inline_tex(&g)).unwrap_or_default();
            let den = read_group_raw(chars, i).map(|g| inline_tex(&g)).unwrap_or_default();
            let wrap_part = |p: &str| {
                if p.contains(' ') || p.contains('+') || p.contains('-') {
                    format!("({p})")
                } else {
                    p.to_string()
                }
            };
            out.push_str(&format!("{}/{}", wrap_part(&num), wrap_part(&den)));
        }
        "sqrt" => {
            skip_ws(chars, i);
            let mut root = None;
            if *i < chars.len() && chars[*i] == '[' {
                *i += 1;
                let mut r = String::new();
                parse_seq(chars, i, Some(']'), &mut r);
                root = Some(r);
            }
            let inner = read_group_raw(chars, i).map(|g| inline_tex(&g)).unwrap_or_default();
            if let Some(r) = root {
                if let Some(sup) = to_superscript(r.trim()) {
                    out.push_str(&sup);
                }
            }
            out.push('√');
            if inner.chars().count() <= 1 {
                out.push_str(&inner);
            } else {
                out.push('(');
                out.push_str(&inner);
                out.push(')');
            }
        }
        "text" | "textrm" | "mathrm" | "mathbf" | "mathit" | "mathsf" | "mathtt" | "operatorname" | "mbox" => {
            if let Some(arg) = read_group_raw(chars, i) {
                out.push_str(&inline_tex(&arg));
            }
        }
        "mathbb" => {
            if let Some(arg) = read_group_raw(chars, i) {
                for ch in arg.chars() {
                    out.push(blackboard(ch));
                }
            }
        }
        "hat" | "bar" | "overline" | "vec" | "tilde" => {
            if let Some(arg) = read_group_raw(chars, i) {
                let inner = inline_tex(&arg);
                out.push_str(&inner);
                match cmd {
                    "hat" => out.push('\u{0302}'),
                    "bar" | "overline" => out.push('\u{0304}'),
                    "vec" => out.push('\u{20D7}'),
                    "tilde" => out.push('\u{0303}'),
                    _ => {}
                }
            }
        }
        "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "displaystyle" | "textstyle" => {
            skip_ws(chars, i);
            if *i < chars.len() && chars[*i] == '.' {
                *i += 1;
            }
        }
        "quad" | "qquad" => out.push_str("  "),
        _ => {
            if let Some(sym) = symbol(cmd) {
                out.push_str(sym);
            } else if is_named_func(cmd) {
                if out.chars().last().is_some_and(|c| c.is_alphanumeric()) {
                    out.push(' ');
                }
                out.push_str(cmd);
            } else {
                out.push('\\');
                out.push_str(cmd);
            }
        }
    }
}

fn is_named_func(cmd: &str) -> bool {
    matches!(
        cmd,
        "sin"
            | "cos"
            | "tan"
            | "cot"
            | "sec"
            | "csc"
            | "arcsin"
            | "arccos"
            | "arctan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "log"
            | "ln"
            | "exp"
            | "lim"
            | "min"
            | "max"
            | "sup"
            | "inf"
            | "arg"
            | "det"
            | "dim"
            | "gcd"
            | "ker"
            | "deg"
            | "Pr"
            | "mod"
            | "bmod"
            | "pmod"
    )
}

fn symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // Greek lowercase
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" | "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" | "vartheta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" | "varpi" => "π",
        "rho" | "varrho" => "ρ",
        "sigma" | "varsigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" | "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        // Greek uppercase
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // Operators & relations
        "times" => "×",
        "div" => "÷",
        "cdot" | "centerdot" => "·",
        "circ" => "∘",
        "bullet" => "•",
        "pm" => "±",
        "mp" => "∓",
        "leq" | "le" => "≤",
        "geq" | "ge" => "≥",
        "neq" | "ne" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" | "cong" => "≅",
        "propto" => "∝",
        "ll" => "≪",
        "gg" => "≫",
        // Calculus & big operators
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "oint" => "∮",
        "infty" => "∞",
        "partial" => "∂",
        "nabla" => "∇",
        // Logic & sets
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "emptyset" | "varnothing" => "∅",
        "setminus" => "∖",
        "oplus" => "⊕",
        "otimes" => "⊗",
        // Arrows
        "to" | "rightarrow" => "→",
        "leftarrow" | "gets" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        // Delimiters & ellipsis
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "star" => "★",
        "prime" => "′",
        "degree" => "°",
        "therefore" => "∴",
        "because" => "∵",
        "checkmark" => "✓",
        _ => return None,
    })
}

fn blackboard(c: char) -> char {
    match c {
        'C' => 'ℂ',
        'H' => 'ℍ',
        'N' => 'ℕ',
        'P' => 'ℙ',
        'Q' => 'ℚ',
        'R' => 'ℝ',
        'Z' => 'ℤ',
        other => other,
    }
}

fn to_superscript(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let mapped = match c {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            '9' => '⁹',
            '+' => '⁺',
            '-' => '⁻',
            '=' => '⁼',
            '(' => '⁽',
            ')' => '⁾',
            'n' => 'ⁿ',
            'i' => 'ⁱ',
            'T' => 'ᵀ',
            '*' => '∗',
            ' ' => ' ',
            _ => return None,
        };
        out.push(mapped);
    }
    Some(out)
}

fn to_subscript(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let mapped = match c {
            '0' => '₀',
            '1' => '₁',
            '2' => '₂',
            '3' => '₃',
            '4' => '₄',
            '5' => '₅',
            '6' => '₆',
            '7' => '₇',
            '8' => '₈',
            '9' => '₉',
            '+' => '₊',
            '-' => '₋',
            '=' => '₌',
            '(' => '₍',
            ')' => '₎',
            'a' => 'ₐ',
            'e' => 'ₑ',
            'h' => 'ₕ',
            'i' => 'ᵢ',
            'j' => 'ⱼ',
            'k' => 'ₖ',
            'l' => 'ₗ',
            'm' => 'ₘ',
            'n' => 'ₙ',
            'o' => 'ₒ',
            'p' => 'ₚ',
            'r' => 'ᵣ',
            's' => 'ₛ',
            't' => 'ₜ',
            'u' => 'ᵤ',
            'v' => 'ᵥ',
            'x' => 'ₓ',
            ' ' => ' ',
            _ => return None,
        };
        out.push(mapped);
    }
    Some(out)
}

fn normalize_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_common_latex_to_unicode() {
        assert_eq!(inline_tex(r"O(n \log n)"), "O(n log n)");
        assert_eq!(inline_tex(r"\alpha + \beta \leq \gamma"), "α + β ≤ γ");
        assert_eq!(inline_tex(r"x^2 + y_i = z_0"), "x² + yᵢ = z₀");
        assert_eq!(inline_tex(r"\sum_{i=1}^n x_i"), "∑ᵢ₌₁ⁿ xᵢ");
        assert_eq!(inline_tex(r"\forall x \in \mathbb{R}, \sqrt{x} \geq 0"), "∀ x ∈ ℝ, √x ≥ 0");
        assert_eq!(inline_tex(r"\frac{a + b}{c}"), "(a + b)/c");
    }

    #[test]
    fn rejects_currency_spans_between_dollar_signs() {
        assert!(!looks_like_math("1.00 and output is"));
        assert!(!looks_like_math("4.99"));
        assert!(looks_like_math(r"\alpha + \beta"));
        assert!(looks_like_math("O(n log n)"));
        assert!(looks_like_math("x^2"));
        assert!(looks_like_math("n"));
    }

    #[test]
    fn stacks_simple_display_fractions_when_wide_enough() {
        let t = Theme::nexo();
        let lines = render_display(r"E = \frac{a + b}{2}", 40, &t);
        let texts: Vec<String> = lines.iter().map(crate::render::markdown::text_of).collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(texts[0].contains("a + b"));
        assert!(texts[1].contains("E = ") && texts[1].contains("───"));
        assert!(texts[2].contains('2'));
    }
}

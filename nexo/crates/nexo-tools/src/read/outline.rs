//! Structural outlines for large files requested without a line range or symbol.
//!
//! Rust files use `rust_items::outline` (`syn` AST with exact 1-based line spans).
//! Other common source, markup, and config formats use fast, dependency-free line scanners.

use std::path::Path;

/// Minimum structured items required to return an outline rather than raw lines.
const MIN_ITEMS: usize = 3;
/// Maximum outline items emitted so a gigantic file stays compact.
const MAX_ITEMS: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    kind: &'static str,
    name: String,
    start: usize,
    end: Option<usize>,
}

/// Build an outline for `path` if it is a supported structured format with enough items
/// and the outline is substantially smaller than reading up to `cap` characters.
pub(super) fn build(path: &Path, shown: &str, text: &str, total_lines: usize, cap: usize) -> Option<String> {
    let ext = path.extension().and_then(|e| e.to_str())?.to_ascii_lowercase();
    let entries = match ext.as_str() {
        "rs" => rust_outline(text),
        "py" | "pyi" => python_outline(text),
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => js_ts_outline(text),
        "go" => go_outline(text),
        "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "java" | "cs" | "kt" | "swift" | "rb" => generic_code_outline(text),
        "md" | "markdown" => markdown_outline(text),
        "toml" | "ini" => toml_outline(text),
        _ => return None,
    };
    if entries.len() < MIN_ITEMS {
        return None;
    }
    let bytes = text.len();
    let kb = (bytes + 512) / 1024;
    let is_rust = ext == "rs";
    let mut out = format!("{shown}: {total_lines} lines (~{kb} KB) — structural outline ({} items):\n", entries.len());
    for entry in entries.iter().take(MAX_ITEMS) {
        let span = match entry.end {
            Some(e) if e > entry.start => format!("L{}-{e}", entry.start),
            _ => format!("L{}", entry.start),
        };
        if entry.kind.is_empty() {
            out.push_str(&format!("  {span:<12} {}\n", entry.name));
        } else {
            out.push_str(&format!("  {span:<12} {} {}\n", entry.kind, entry.name));
        }
    }
    if entries.len() > MAX_ITEMS {
        out.push_str(&format!("  … {} more items\n", entries.len() - MAX_ITEMS));
    }
    let hint = if is_rust {
        "Read specific lines with `offset` and `limit`, or read one item directly with `symbol`."
    } else {
        "Read specific lines with `offset` and `limit` (e.g. `offset: 1, limit: 200`)."
    };
    out.push_str(&format!("\n{hint}\n"));

    // Only return an outline when it saves at least half the size of reading up to `cap`.
    let raw_budget = text.len().min(cap);
    if out.len().saturating_mul(2) >= raw_budget {
        return None;
    }
    Some(out)
}

fn rust_outline(text: &str) -> Vec<Entry> {
    match crate::rust_items::outline(text) {
        Ok(items) => items
            .into_iter()
            .map(|e| Entry { kind: e.kind, name: e.name, start: e.start_line, end: Some(e.end_line) })
            .collect(),
        Err(_) => generic_code_outline(text),
    }
}

fn python_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut class_stack: Vec<(usize, String)> = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        while class_stack.last().is_some_and(|(ind, _)| indent <= *ind) {
            class_stack.pop();
        }
        if let Some(rest) = trimmed.strip_prefix("class ") {
            if let Some(name) = ident_head(rest) {
                let full = qual(&class_stack, name);
                out.push(Entry { kind: "class", name: full.clone(), start: idx + 1, end: None });
                class_stack.push((indent, name.to_string()));
            }
        } else if let Some(rest) = trimmed.strip_prefix("async def ").or_else(|| trimmed.strip_prefix("def ")) {
            if let Some(name) = ident_head(rest) {
                let full = qual(&class_stack, name);
                out.push(Entry { kind: "def", name: full, start: idx + 1, end: None });
            }
        }
    }
    out
}

fn qual(stack: &[(usize, String)], name: &str) -> String {
    if stack.is_empty() {
        name.to_string()
    } else {
        let prefix: Vec<&str> = stack.iter().map(|(_, s)| s.as_str()).collect();
        format!("{}.{name}", prefix.join("."))
    }
}

fn js_ts_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") {
            continue;
        }
        let s = strip_prefixes(t, &["export ", "default ", "declare ", "abstract ", "async "]);
        for (kw, kind) in [
            ("function ", "fn"),
            ("class ", "class"),
            ("interface ", "interface"),
            ("type ", "type"),
            ("enum ", "enum"),
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                if let Some(name) = ident_head(rest) {
                    out.push(Entry { kind, name: name.to_string(), start: idx + 1, end: None });
                }
                break;
            }
        }
        // Top-level arrow function / exported const: `export const foo = (...) =>`
        if line.len() == t.len() {
            if let Some(rest) = s.strip_prefix("const ") {
                if (rest.contains("=>") || rest.contains("function")) && !rest.starts_with('{') {
                    if let Some(name) = ident_head(rest) {
                        out.push(Entry { kind: "const", name: name.to_string(), start: idx + 1, end: None });
                    }
                }
            }
        }
    }
    out
}

fn go_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("func ") {
            let trimmed = rest.trim_start();
            let name = if let Some(after_recv) = trimmed.strip_prefix('(') {
                after_recv.split_once(')').and_then(|(recv, tail)| {
                    let r = recv.split_whitespace().last().unwrap_or("").trim_start_matches('*');
                    let f = ident_head(tail.trim_start())?;
                    Some(format!("{r}.{f}"))
                })
            } else {
                ident_head(trimmed).map(str::to_string)
            };
            if let Some(name) = name {
                out.push(Entry { kind: "func", name, start: idx + 1, end: None });
            }
        } else if let Some(rest) = line.strip_prefix("type ") {
            if let Some(name) = ident_head(rest) {
                out.push(Entry { kind: "type", name: name.to_string(), start: idx + 1, end: None });
            }
        }
    }
    out
}

fn generic_code_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with('*') {
            continue;
        }
        let s = strip_prefixes(
            t,
            &[
                "pub ",
                "public ",
                "private ",
                "protected ",
                "internal ",
                "static ",
                "final ",
                "abstract ",
                "override ",
                "async ",
                "virtual ",
                "inline ",
                "extern ",
                "data ",
                "sealed ",
                "open ",
                "struct ",
            ],
        );
        for (kw, kind) in [
            ("fn ", "fn"),
            ("def ", "def"),
            ("func ", "func"),
            ("fun ", "fun"),
            ("class ", "class"),
            ("struct ", "struct"),
            ("enum ", "enum"),
            ("interface ", "interface"),
            ("trait ", "trait"),
            ("module ", "module"),
        ] {
            if let Some(rest) = s.strip_prefix(kw) {
                if let Some(name) = ident_head(rest) {
                    out.push(Entry { kind, name: name.to_string(), start: idx + 1, end: None });
                }
                break;
            }
        }
    }
    out
}

fn markdown_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (idx, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
            let heading = t[hashes + 1..].trim();
            if !heading.is_empty() {
                out.push(Entry { kind: "", name: format!("{} {heading}", &t[..hashes]), start: idx + 1, end: None });
            }
        }
    }
    out
}

fn toml_outline(text: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') && t.len() >= 3 {
            out.push(Entry { kind: "", name: t.to_string(), start: idx + 1, end: None });
        }
    }
    out
}

fn strip_prefixes<'a>(mut s: &'a str, prefixes: &[&str]) -> &'a str {
    loop {
        let mut changed = false;
        for &p in prefixes {
            if let Some(rest) = s.strip_prefix(p) {
                s = rest.trim_start();
                changed = true;
            }
        }
        if !changed {
            return s;
        }
    }
}

fn ident_head(s: &str) -> Option<&str> {
    let s = s.trim_start();
    let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$')).unwrap_or(s.len());
    let name = &s[..end];
    (!name.is_empty() && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$'))
        .then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_outline_returns_compact_spans_for_large_file() {
        let mut src = String::new();
        for i in 0..8 {
            src.push_str(&format!("pub fn handler_{i}(x: i32) -> i32 {{\n"));
            for j in 0..80 {
                src.push_str(&format!("    let v_{j} = x + {j};\n"));
            }
            src.push_str("    x\n}\n\n");
        }
        let total = src.lines().count();
        let out = build(Path::new("src/api.rs"), "src/api.rs", &src, total, 64_000).expect("outline");
        assert!(out.contains("structural outline (8 items)"));
        assert!(out.contains("fn handler_0"));
        assert!(out.contains("fn handler_7"));
        assert!(out.contains("`symbol`"));
        assert!(out.len() * 2 < src.len());
    }

    #[test]
    fn python_and_ts_and_markdown_outlines_work() {
        let mut py = String::from("class Engine:\n");
        for i in 0..6 {
            py.push_str(&format!("    def step_{i}(self):\n"));
            for j in 0..100 {
                py.push_str(&format!("        x = {j}\n"));
            }
        }
        let o = build(Path::new("engine.py"), "engine.py", &py, py.lines().count(), 64_000).expect("py outline");
        assert!(o.contains("class Engine") && o.contains("def Engine.step_5"), "{o}");

        let mut md = String::new();
        for i in 0..6 {
            md.push_str(&format!("## Section {i}\n{}\n", "paragraph text line\n".repeat(100)));
        }
        let om = build(Path::new("GUIDE.md"), "GUIDE.md", &md, md.lines().count(), 64_000).expect("md outline");
        assert!(om.contains("## Section 0") && om.contains("## Section 5"), "{om}");
    }

    #[test]
    fn outline_skipped_when_not_much_smaller_than_file_or_budget() {
        let dense: String = (0..1400).map(|i| format!("fn item_{i:05}(x: u32) -> u32 {{ x + {i} }}\n")).collect();
        // On a small 6k cap, a 1400-item outline is bigger than the cap -> skipped.
        assert!(build(Path::new("big.rs"), "big.rs", &dense, 1400, 6_000).is_none());
    }
}

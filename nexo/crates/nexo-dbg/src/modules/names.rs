//! Demangled names as a person types them.

use nexo_bin::Image;

/// A name without what a person leaves out: the Rust hash (`::h0123456789abcdef`) and a C++ argument list and
/// `const`, after demangling it when it is still mangled.
pub(crate) fn plain_name(name: &str) -> String {
    let d = nexo_bin::demangle(name);
    let mut s = d.trim();
    if let Some(r) = s.strip_suffix(" const") {
        s = r.trim_end();
    }
    if s.ends_with(')') {
        let mut depth = 0usize;
        for (i, c) in s.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => {
                    depth -= 1;
                    if depth == 0 {
                        // `operator()(int)`: the first pair belongs to the name
                        s = if s[..i].ends_with("operator") { s } else { s[..i].trim_end() };
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(i) = s.rfind("::h") {
        let h = &s[i + 3..];
        if h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
            s = &s[..i];
        }
    }
    s.to_string()
}

/// Whether the demangled name `sym` is the one a person typed (`want`), ignoring the hash and the argument list.
pub(crate) fn demangled_eq(sym: &str, want: &str) -> bool {
    !want.is_empty() && plain_name(sym) == plain_name(want)
}

/// The functions of `img` whose demangled name is `want`, as (`file!name`, memory address).
pub(super) fn demangled_hits(img: &Image, bias: u64, want: &str, file: &str, out: &mut Vec<(String, u64)>) {
    let shown = |n: &str| if file.is_empty() { n.to_string() } else { format!("{file}!{n}") };
    for s in img.symbols.iter().filter(|s| s.func && demangled_eq(&s.name, want)) {
        out.push((shown(&s.name), s.addr.wrapping_add(bias)));
    }
    for e in img.exports.iter().filter(|e| demangled_eq(&e.name, want)) {
        out.push((shown(&e.name), e.addr.wrapping_add(bias)));
    }
}

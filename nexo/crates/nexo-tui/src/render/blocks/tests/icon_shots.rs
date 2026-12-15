use super::*;
use nexo_core::config::IconMode;

fn call(name: &str, summary: &str, args: serde_json::Value) -> Block {
    Block::Tool {
        id: "i1".into(),
        name: name.into(),
        summary: summary.into(),
        args,
        status: ToolStatus::Done,
        progress: vec![],
        output: None,
        started: None,
        elapsed_ms: None,
        folded: true,
    }
}

fn sample() -> Vec<Block> {
    vec![
        call("web_search", "web_search: rust icons", serde_json::json!({"query": "rust icons"})),
        call("grep", "grep: fn main", serde_json::json!({"pattern": "fn main"})),
        call("bash", "bash: python3 tool.py", serde_json::json!({"command": "python3 tool.py"})),
        call("bash", "bash: sudo nice -n 19 cargo build", serde_json::json!({"command": "sudo nice -n 19 cargo build"})),
        call("edit", "edit src/lib.rs", serde_json::json!({"path": "src/lib.rs"})),
    ]
}

/// The fixed sample in each mode; `NEXO_ICON_SHOTS=<dir>` also writes `<dir>/<mode>.txt`.
#[test]
fn the_sample_folds_to_one_short_aligned_line_in_every_mode() {
    let theme = Theme::mono();
    let modes = [("unicode", IconMode::Unicode), ("nerd", IconMode::Nerd), ("ascii", IconMode::Ascii)];
    let mut shots = Vec::new();
    for (word, mode) in modes {
        let mut out = String::new();
        for b in sample() {
            let rows = texts(&b.render(80, &theme, RenderOpts { icons: mode, ..opts() }));
            assert_eq!(rows.len(), 1, "{word}: {rows:?}");
            let row = rows[0].trim_end().to_string();
            assert!(width(&row) <= 80, "{word}: {row}");
            assert_eq!(width(&row), row.chars().count(), "{word}: one cell per char: {row}");
            if mode == IconMode::Ascii {
                assert!(row.is_ascii(), "{row}");
            }
            let Block::Tool { name, .. } = &b else { unreachable!() };
            assert!(!row.contains(&format!(" {name} ")) || name == "bash", "{word}: the name gives way: {row}");
            out.push_str(&format!("{row:<44} | {} cols\n", width(&row)));
        }
        shots.push((word, out));
    }
    let unicode = &shots[0].1;
    assert!(unicode.contains("⌕ rust icons") && unicode.contains("⊙ fn main"), "{unicode}");
    assert!(unicode.contains("▸ python3 tool.py"), "{unicode}");
    assert!(shots[1].1.contains("\u{e73c} tool.py"), "{}", shots[1].1);
    assert!(shots[1].1.contains("\u{f489} sudo nice -n 19 \u{e7a8} build"), "{}", shots[1].1);
    if let Ok(dir) = std::env::var("NEXO_ICON_SHOTS") {
        std::fs::create_dir_all(&dir).unwrap();
        for (word, out) in &shots {
            std::fs::write(format!("{dir}/{word}.txt"), out).unwrap();
        }
    }
}

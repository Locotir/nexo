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
        call(
            "bash",
            "bash: sudo nice -n 19 cargo build",
            serde_json::json!({"command": "sudo nice -n 19 cargo build"}),
        ),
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

/// A copy of a folded head takes the words the icons stand for: the whole row or the icon and its
/// text give the command as written, the program glyph alone gives the program, the text alone as shown.
#[test]
fn a_copy_of_a_folded_head_gives_the_words_never_the_glyph() {
    use crate::select::{LineInfo, Pos, Selection};
    let theme = Theme::mono();
    let copy = |b: &Block, mode: IconMode, from: usize, to: usize| {
        let (lines, meta) = b.render_meta(80, &theme, RenderOpts { icons: mode, ..opts() });
        let info = LineInfo {
            text: crate::render::markdown::text_of(&lines[0]),
            margin: meta.margin as usize,
            swaps: meta.swaps_of(0).map(|s| (s.col as usize, s.cols as usize, s.text.clone())).collect(),
            ..Default::default()
        };
        let mut sel = Selection::new(Pos { line: 0, col: from });
        sel.head = Pos { line: 0, col: to };
        sel.extract_clean(&[info])
    };
    let calls = sample();
    let (web, python, sudo) = (&calls[0], &calls[2], &calls[3]);
    let all = usize::MAX - 1;
    for mode in [IconMode::Unicode, IconMode::Nerd, IconMode::Ascii] {
        assert_eq!(copy(python, mode, 0, all), "python3 tool.py", "{mode:?}");
        assert_eq!(copy(sudo, mode, 0, all), "sudo nice -n 19 cargo build", "{mode:?}");
        assert_eq!(copy(web, mode, 0, all), "rust icons", "{mode:?}");
        // the text alone, as it is shown
        assert_eq!(copy(web, mode, 2, 5), "rust", "{mode:?}");
    }
    // nerd: `<python> tool.py`; the glyph alone is the program, the arguments alone stay as they are
    assert_eq!(copy(python, IconMode::Nerd, 0, 0), "python3");
    assert_eq!(copy(python, IconMode::Nerd, 0, 8), "python3 tool.py");
    assert_eq!(copy(python, IconMode::Nerd, 2, 8), "tool.py");
    // nerd after a prefix: `<shell> sudo nice -n 19 <cargo> build`
    let cargo = 2 + width("sudo nice -n 19 ");
    assert_eq!(copy(sudo, IconMode::Nerd, cargo, cargo), "cargo");
    assert_eq!(copy(sudo, IconMode::Nerd, 2, all), "sudo nice -n 19 cargo build");
    assert_eq!(copy(sudo, IconMode::Nerd, 2, 5), "sudo");
    // a kind's icon alone stands for no words
    assert_eq!(copy(web, IconMode::Unicode, 0, 0), "");
}

/// The head of a folded group during the turn leads with its last call's icon; a copy of it gives the
/// call's words as the call's own row does, at any width.
#[test]
fn a_copy_of_a_folded_group_head_gives_the_words_never_the_glyph() {
    use crate::render::group::{header_swaps, HeadTail};
    use crate::select::{LineInfo, Pos, Selection};
    let theme = Theme::mono();
    let all = usize::MAX - 1;
    let copy = |cmd: &str, mode: IconMode, w: usize, from: usize, to: usize| {
        let members = [
            call("bash", "bash: ls", serde_json::json!({"command": "ls"})),
            call("bash", &format!("bash: {cmd}"), serde_json::json!({"command": cmd})),
        ];
        let tail = HeadTail { show_call: true, live_headline: true, spend: "", icons: mode };
        let (line, swaps) = header_swaps(&members, true, 0, w, &theme, nexo_core::config::Detail::Full, tail);
        let info = LineInfo {
            text: crate::render::markdown::text_of(&line),
            swaps: swaps.iter().map(|s| (s.col as usize, s.cols as usize, s.text.clone())).collect(),
            ..Default::default()
        };
        let mut sel = Selection::new(Pos { line: 0, col: from });
        sel.head = Pos { line: 0, col: to };
        (info.text.clone(), sel.extract_clean(&[info]))
    };
    for w in [80, 20] {
        for mode in [IconMode::Unicode, IconMode::Nerd, IconMode::Ascii] {
            for cmd in
                ["python3 tool.py", "sudo nice -n 19 cargo build --locked", "python3 test_of_the_long_arguments.py"]
            {
                let (shown, copied) = copy(cmd, mode, w, 0, all);
                assert_eq!(copied, cmd, "{w} {mode:?}: {shown}");
            }
        }
    }
    // nerd: the glyph alone is the program, at 80 and 20 columns
    for w in [80, 20] {
        let (shown, glyph) = copy("python3 tool.py", IconMode::Nerd, w, 0, 0);
        assert!(shown.starts_with('\u{e73c}'), "{w}: {shown}");
        assert_eq!(glyph, "python3", "{w}");
    }
}

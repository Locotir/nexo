use super::*;

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn reg(n: &str) -> bool {
    matches!(n, "rax" | "rbp" | "rip" | "rsp")
}

#[test]
fn aliases_and_slash_formats_map_to_the_debuggers_names() {
    assert_eq!(base_name("x/20bx"), "x");
    assert_eq!(base_name("p/x"), "p");
    assert_eq!(base_name("backtrace"), "bt");
    assert!(THREAD_APPLY.contains("threads --bt N"));
    assert_eq!(base_name("disassemble"), "dis");
    assert_eq!(base_name("si"), "step");
    assert_eq!(base_name("ni"), "next");
    assert_eq!(base_name("tb"), "tbreak");
    assert_eq!(base_name("mem"), "mem");
}

#[test]
fn scripts_split_at_semicolons_and_lines_outside_quotes() {
    let t = "set pagination off\n# a comment\nbreak *0x10; printf \"a;b %d\\n\", 3\r\ncommands\nsilent\nend\n";
    assert_eq!(units(t), ["set pagination off", "break *0x10", "printf \"a;b %d\\n\", 3", "commands", "silent", "end"]);
    assert_eq!(units(""), Vec::<String>::new());
}

#[test]
fn arguments_split_at_top_level_commas_only() {
    assert_eq!(
        split_args("*(void**)$v, *(void**)($v+8), f(1, 2), \"a,b\""),
        ["*(void**)$v", "*(void**)($v+8)", "f(1, 2)", "\"a,b\""]
    );
}

#[test]
fn a_format_and_its_arguments_are_found_with_or_without_the_quotes() {
    // as split_words leaves it: quotes gone, the comma stuck to the format
    let (f, a) = printf_parts("begin=%p end=%p\\n, *(void**)$v, *(void**)($v+8)").unwrap();
    assert_eq!(f, "begin=%p end=%p\\n");
    assert_eq!(a, ["*(void**)$v", "*(void**)($v+8)"]);
    // a comma inside the format
    let (f, a) = printf_parts("n=%d, m=%d\\n, 1, 2").unwrap();
    assert_eq!((f.as_str(), a.len()), ("n=%d, m=%d\\n", 2));
    // with the quotes
    let (f, a) = printf_parts("\"x %s\\n\", $k").unwrap();
    assert_eq!((f.as_str(), a), ("x %s\\n", vec!["$k".to_string()]));
    let (f, a) = printf_parts("\"just text\\n\"").unwrap();
    assert_eq!((f.as_str(), a.len()), ("just text\\n", 0));
    assert!(printf_parts("%d %d\\n, 1").is_err());
    assert!(printf_parts("").is_err());
}

#[test]
fn formats_render_like_c() {
    let p = parse_format(&unescape("a=%d b=%08x c=%-4s| %lu %c %p %%\\n")).unwrap();
    assert_eq!(conversions(&p), 6);
    let convs: Vec<Conv> =
        p.iter().filter_map(|x| if let Piece::Conv(c) = x { Some(c.clone()) } else { None }).collect();
    assert_eq!(render_int(&convs[0], 0xffff_ffff), "-1");
    assert_eq!(render_int(&convs[1], 0x2f), "0000002f");
    assert_eq!(render_str(&convs[2], "ab"), "ab  ");
    assert_eq!(render_int(&convs[3], u64::MAX), u64::MAX.to_string());
    assert_eq!(render_int(&convs[4], 0x41), "A");
    assert_eq!(render_int(&convs[5], 0), "(nil)");
    assert_eq!(render_int(&convs[5], 0x7ffe_0000), "0x7ffe0000");
    assert_eq!(unescape("a\\n\\t\\\\\\x41\\101"), "a\n\t\\AA");
    assert!(parse_format("%q").is_err() || parse_format("%y").is_err());
}

#[test]
fn x_formats_parse_with_gdbs_defaults() {
    assert_eq!(parse_xfmt("20bx").unwrap(), XFmt { count: 20, fmt: 'x', size: 1 });
    assert_eq!(parse_xfmt("s").unwrap(), XFmt { count: 1, fmt: 's', size: 1 });
    assert_eq!(parse_xfmt("4gx").unwrap(), XFmt { count: 4, fmt: 'x', size: 8 });
    assert_eq!(parse_xfmt("xg").unwrap().size, 8);
    assert_eq!(parse_xfmt("3i").unwrap().count, 3);
    assert_eq!(parse_xfmt("").unwrap(), XFmt { count: 1, fmt: 'x', size: 4 });
    assert!(parse_xfmt("5q").is_err());
    assert_eq!(show_unit('x', 1, 0x3), "0x03");
    assert_eq!(show_unit('x', 4, 0x31), "0x00000031");
    assert_eq!(show_unit('d', 1, 0xff), "-1");
    assert_eq!(show_unit('u', 1, 0xff), "255");
    assert_eq!(show_unit('c', 1, 0x30), "48 '0'");
    assert_eq!(show_unit('t', 1, 5), "00000101");
    assert_eq!(per_line('x', 1), 8);
    assert_eq!(per_line('x', 4), 4);
    assert_eq!(per_line('x', 8), 2);
}

#[test]
fn set_tells_settings_variables_registers_and_memory_apart() {
    let k = |l: &str| set_kind(&crate::split_words(l), &reg);
    assert_eq!(k("set pagination off"), SetKind::Noise);
    assert_eq!(k("set confirm off"), SetKind::Noise);
    assert_eq!(k("set debuginfod enabled off"), SetKind::Noise);
    assert_eq!(k("set $v = (void*)($rbp-0x310)"), SetKind::Var);
    assert_eq!(k("set $k=*(void**)($rbp-0x378)"), SetKind::Var);
    assert_eq!(k("set $rax = 5"), SetKind::Register("rax".into(), "5".into()));
    assert_eq!(k("set var $rip = main"), SetKind::Register("rip".into(), "main".into()));
    assert_eq!(k("set var x = 1"), SetKind::Memory);
    assert_eq!(k("set {int}0x1000 = 1"), SetKind::Memory);
    assert_eq!(k("set args -e t.bin"), SetKind::Args(s(&["-e", "t.bin"])));
    assert_eq!(k("set environment A=1"), SetKind::Env("A".into(), "1".into()));
    assert_eq!(k("set environment A 1 2"), SetKind::Env("A".into(), "1 2".into()));
    assert_eq!(k("set env A = 1"), SetKind::Env("A".into(), "1".into()));
    assert_eq!(k("set cwd /tmp"), SetKind::Cwd("/tmp".into()));
    assert_eq!(k("set follow-fork-mode child"), SetKind::Follow("child"));
    assert_eq!(k("set detach-on-fork off"), SetKind::Follow("both"));
    assert_eq!(k("set detach-on-fork on"), SetKind::Follow("detach"));
    assert_eq!(k("set disable-randomization off"), SetKind::Randomization { off: false });
    assert_eq!(k("set disable-randomization"), SetKind::Randomization { off: true });
    assert_eq!(k("set $a == 1"), SetKind::Memory);
}

#[test]
fn a_gdb_script_with_run_last_becomes_start_then_the_rest_then_cont() {
    let parts = units(
        "set pagination off\nbreak *0x10\ncommands\nsilent\nprintf \"x\\n\"\ncontinue\nend\nrun -e t.bin -p 0\nx/4x $rsp\nquit",
    );
    assert!(plan(&parts, &reg).is_err(), "a run with no program named is told so");
    let mut with_file = vec!["file ./prog".to_string()];
    with_file.extend(parts.clone());
    let p = plan(&with_file, &reg).unwrap().unwrap();
    assert_eq!(p.start, "run ./prog -e t.bin -p 0");
    assert_eq!(
        p.rest,
        ["break *0x10", "commands", "silent", "printf \"x\\n\"", "continue", "end", RUN_CONT, "x/4x $rsp"]
    );
    assert_eq!(p.dropped, 1);
    assert!(p.end);
    // the run carries its own program in the debugger's shape, with set args
    let q = units("break main\nset args a b\nrun ./p");
    let p = plan(&q, &reg).unwrap().unwrap();
    assert_eq!(p.start, "run ./p a b");
    assert_eq!(p.rest, ["break main", RUN_CONT]);
    // `run` first is the debugger's own shape: left alone
    assert_eq!(plan(&units("run ./p; cont"), &reg), Ok(None));
    assert_eq!(plan(&units("break main; cont"), &reg), Ok(None));
    // start stops at main and does not continue
    let p = plan(&units("file ./p\nbreak helper\nstart"), &reg).unwrap().unwrap();
    assert_eq!(p.start, "run --main ./p");
    assert_eq!(p.rest, ["break helper"]);
}

#[test]
fn single_quotes_keep_a_semicolon_whole() {
    assert_eq!(units("print c == ';'; cont"), s(&["print c == ';'", "cont"]));
    assert_eq!(units("find --grep 'a;b'; fn main"), s(&["find --grep 'a;b'", "fn main"]));
    assert_eq!(units("print '\\''; cont"), s(&["print '\\''", "cont"]));
    // a double quote inside single quotes, and an apostrophe inside double quotes, open nothing
    assert_eq!(units("print '\"'; a"), s(&["print '\"'", "a"]));
    assert_eq!(units("note \"it's\"; b"), s(&["note \"it's\"", "b"]));
    // an apostrophe in a comment line does not swallow the lines after it
    assert_eq!(units("# don't\nrun"), s(&["run"]));
}

#[test]
fn an_apostrophe_in_prose_and_an_unclosed_single_quote_are_plain_characters() {
    assert_eq!(units("note 0x401000 the user's key; xref 0x401000").len(), 2);
    assert_eq!(units("echo don't; cont"), s(&["echo don't", "cont"]));
    assert_eq!(units("a; find 'x; b"), s(&["a", "find 'x", "b"]));
    assert_eq!(units("print c=='x'; print c=='\\''; d"), s(&["print c=='x'", "print c=='\\''", "d"]));
    // a double quote left open still keeps the rest as one part
    assert_eq!(units("a; say \"x; b"), s(&["a", "say \"x; b"]));
}

#[test]
fn record_is_a_command_and_the_reverse_ones_say_what_to_type() {
    // `record` has its own command now: no hint stands in its place
    assert_eq!(hint("record"), None);
    assert_eq!(base_name("record"), "record");
    for c in ["reverse-step", "reverse-next", "reverse-finish", "rs"] {
        let h = hint(c).unwrap_or_else(|| panic!("{c} has no hint"));
        assert!(h.contains("back N") && h.contains("back --reg R") && h.contains("back --mem A"), "{c}: {h}");
        assert!(h.contains("does not undo"), "{c}: {h}");
    }
    assert_eq!(hint("checkpoint"), None);
    assert_eq!(hint("restart"), None);
    for c in ["reverse-step", "rs"] {
        assert!(hint(c).unwrap().contains("checkpoint"), "{c}");
    }
    // the two that undo are commands now
    assert_eq!((base_name("reverse-stepi"), base_name("rsi")), ("rstepi", "rstepi"));
    assert_eq!((base_name("reverse-continue"), base_name("rc")), ("rcont", "rcont"));
    assert_eq!((hint("rsi"), hint("rc")), (None, None));
}

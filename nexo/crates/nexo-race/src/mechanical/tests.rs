use super::*;

#[test]
fn collapses_runs() {
    let text = "ok\n".repeat(100);
    let s = squeeze(&text, true);
    assert!(s.contains("more identical lines"), "{s}");
    let paths: String = (0..40).map(|i| format!("src/dir/file{i}.rs\n")).collect();
    assert!(squeeze(&paths, true).starts_with("src/dir/{file0.rs, file1.rs"));
}

#[test]
fn a_long_table_has_the_numbers_of_each_line_read_once() {
    // every line starts a run of the same form and each run is weighed as data: the numbers of a row are
    // read once however many runs it is part of, and the table is still left whole
    let rows: Vec<String> = (0..600).map(|l| format!("luck={l} -> Loot: {} coins", (l * l * 37 + 11) % 1009)).collect();
    NUMBER_READS.with(|n| n.set(0));
    let out = collapse(rows.clone(), true);
    assert_eq!(out, rows);
    let reads = NUMBER_READS.with(|n| n.get());
    // the table is weighed as data (some numbers are read) and no line is read twice
    assert!((1..=rows.len()).contains(&reads), "{reads} reads of {} lines", rows.len());
}

#[test]
fn a_table_of_measurements_is_never_folded() {
    // a sweep the model ran: the numbers are the answer
    let loot = [180, 183, 187, 190, 194, 198, 201, 205, 208, 212, 216, 218, 221, 223, 226, 230, 233, 235, 240];
    let table: String = loot.iter().enumerate().map(|(l, c)| format!("luck={l} -> Loot: {c} coins\n")).collect();
    let pad = "x".repeat(MIN_SAVING);
    let text = format!("{pad}\n{table}");
    assert_eq!(*squeeze(&text, true), text);
    // the same lines with a plain counter are a log and fold
    let log: String = (0..30).map(|i| format!("[12:00:{i:02}] worker 3 handled request {i} in 40 ms\n")).collect();
    assert!(squeeze(&format!("{pad}\n{log}"), true).contains("same pattern"));
    // hexdump rows fold: an address is a counter and the words are masked
    let dump: String =
        (0..30).map(|i| format!("{:08x} 7f3a{i:04x} 00000000 deadbeef 0badf00d\n", 0x3000 + 16 * i)).collect();
    assert!(squeeze(&format!("{pad}\n{dump}"), true).contains("same pattern"));
    // a block of lines per case whose numbers wander is a table too
    let cases: String = (0..6)
        .map(|i| format!("case {i}\n  expected {}\n  got {}\n  diff {}\n", 200 + i * 7, 190 + i * 11, i * i))
        .collect();
    let text = format!("{pad}\n{cases}");
    assert_eq!(*squeeze(&text, true), text);
}

#[test]
fn a_memory_dump_keeps_its_values_and_its_padding_folds() {
    let pad = "x".repeat(MIN_SAVING);
    // what gdb prints for `x/16xg $rsp`: every row has its own values, which are what was asked for
    let stack: String = (0..16)
        .map(|i| {
            let (a, b) = (0x7fff_ffff_e2b0u64 + 16 * i, 0x9c3b_0d5d_2a8f_4e00u64 ^ (0x3f1d_a7c9 * (i + 1)));
            format!("0x{a:x}:\t0x{:016x}\t0x{b:016x}\n", 0x0000_7fff_ffff_e2d0u64 + 0x1234 * i * i)
        })
        .collect();
    let text = format!("{pad}\n{stack}");
    assert_eq!(*squeeze(&text, true), text);
    // rows of zeros (`xxd` has no `*`), the address alone counting up, are padding and fold
    let zeros: String = (0..10)
        .map(|i| format!("{:08x}: 0000 0000 0000 0000 0000 0000 0000 0000  ................\n", 0x2000 + 16 * i))
        .collect();
    let s = squeeze(&format!("{pad}\n{zeros}"), true).into_owned();
    assert!(s.contains("+7 more lines with the same pattern"), "{s}");
}

#[test]
fn a_fold_says_repeats_only_of_the_same_lines() {
    let pad = "x".repeat(MIN_SAVING);
    let same = "movdqa xmm0, cs:xmmword_4340\nmovaps [rsp+var_98], xmm0\n".repeat(12);
    let s = squeeze(&format!("{pad}\n{same}"), true).into_owned();
    assert!(s.contains("block above repeats 11 more times"), "{s}");
    // blocks that differ in a counter are not the same block: the first and the last stay, and the
    // mark says only that they share a form
    let steps: String = (0..12)
        .map(|k| format!("movdqa xmm0, cs:xmmword_{}\nmovaps [rsp+var_{}], xmm0\n", 4340 + 10 * k, 200 - 10 * k))
        .collect();
    let s = squeeze(&format!("{pad}\n{steps}"), true).into_owned();
    assert!(!s.contains("repeats"), "{s}");
    assert!(s.contains("xmmword_4340") && s.contains("var_90") && s.contains("+10 more 2-line blocks"), "{s}");
}

#[test]
fn without_a_way_back_only_exact_folds() {
    let pad = "x".repeat(MIN_SAVING);
    // lines that only share a form go as that form and a row of what differs per line, from which each
    // one comes back
    let log: String =
        (0..30).map(|i| format!("[12:00:{i:02}] worker 3 handled request {i} in 40 ms, id 7f3a{i:04x}\n")).collect();
    let s = squeeze(&format!("{pad}\n{log}"), false).into_owned();
    let head = "[curator] 30 lines of the form «[{}:{}:{}] worker {} handled request {} in {} ms, id {}»; each row below holds what fills its {}, in order:";
    let form = head.split('«').nth(1).unwrap().split('»').next().unwrap();
    let rows: Vec<&str> = s.lines().skip_while(|l| *l != head).skip(1).take(30).collect();
    let back: String = rows
        .iter()
        .map(|r| {
            let mut v = r.split(' ');
            let parts = form.split("{}").enumerate();
            let line: String =
                parts.map(|(k, p)| if k == 0 { p.to_string() } else { format!("{}{p}", v.next().unwrap()) }).collect();
            line + "\n"
        })
        .collect();
    assert_eq!(back, log, "{s}");
    // a table of measurements stays as it is: its numbers are what was asked for
    let sweep: String = (0..30).map(|i| format!("run {i}: loss {}\n", 1000 / (i + 3))).collect();
    let text = format!("{pad}\n{sweep}");
    assert_eq!(*squeeze(&text, false), text);
    // the same line over and over goes as its count, which brings each one back
    let s = squeeze(&format!("{pad}\n{}", "retrying connection to the server\n".repeat(40)), false).into_owned();
    assert!(s.contains("×39 more identical lines"), "{s}");
    // a long line stays whole
    let long = format!("{pad}\n{}", "ab".repeat(2000));
    assert_eq!(*squeeze(&long, false), long);
    // a long run of one form is clipped only with a way back, and the mark says what is missing only
    let rows: String = (0..400).map(|i| format!("row {i} value {}\n", i * 31 % 17)).collect();
    assert_eq!(*squeeze(&rows, false), rows);
    let s = squeeze(&rows, true).into_owned();
    assert!(s.contains("more lines of the same form)") && !s.contains("re-run"), "{s}");
}

#[test]
fn redraws_and_binary_data() {
    // a progress bar drawn again in place keeps its last frame
    let bar: String = (0..=50).map(|i| format!("\r{:>3}% [{:<50}]", i * 2, "#".repeat(i))).collect();
    let text = format!("downloading\n{bar}\ndone\n");
    assert_eq!(squeeze(&text, false), format!("downloading\n100% [{}]\ndone\n", "#".repeat(50)));
    // a status block drawn again by moving the cursor up keeps its last frame too
    let frames: String =
        (0..20).map(|i| format!("\x1b[2A\x1b[2K\rlayer a: {}%\n\x1b[2K\rlayer b: {}%\n", i * 5, i * 3)).collect();
    let s = squeeze(&format!("pulling\n\n\n{frames}ok\n"), false).into_owned();
    assert_eq!(s, "pulling\nlayer a: 95%\nlayer b: 57%\nok\n");
    // a run of one character that is not text goes as its count, exactly
    let zeros = format!("header{}tail\n{}", "\0".repeat(300), "y\n".repeat(3));
    let s = squeeze(&zeros, false).into_owned();
    assert!(s.starts_with("header[curator](300×U+0000)tail"), "{s}");
    // with a way back, a stretch of mixed binary data goes as its length; its words of text stay
    let junk: String = (0..400).map(|i| if i % 3 == 0 { '\u{FFFD}' } else { 'a' }).collect();
    let s = squeeze(&format!("ELF{junk} libc.so.6 {junk}\n"), true).into_owned();
    assert!(s.contains("chars of binary data)") && s.contains("libc.so.6"), "{s}");
}

#[test]
fn repeats_apart_point_to_their_first_copy() {
    let warn = "warning: the function `parse_config` is deprecated since 2.1; see the changelog for details\n  --> src/config/loader.ts:41:7\n   |\n41 |     const cfg = parse_config(raw, { strict: true, env: process.env.NODE_ENV });\n   |                 ^^^^^^^^^^^^\n";
    let text: String = (0..6).map(|i| format!("compiling module {i}\n{warn}")).collect();
    let s = squeeze(&text, false).into_owned();
    assert_eq!(s.matches("is deprecated").count(), 1, "{s}");
    assert_eq!(
        s.matches("again the 5 lines above from the first one that starts «warning: the function").count(),
        5,
        "{s}"
    );
    assert!(s.contains("compiling module 5"), "{s}");
    // a short line is cheaper than a pointer: it stays
    let short: String = (0..40).map(|i| format!("step {i}\nok\n")).collect();
    assert!(!squeeze(&short, false).contains("again"));
}

/// A name made of letters only, so lines that carry it differ in their form, not only in a number.
fn letters(mut k: usize) -> String {
    let mut s = String::new();
    loop {
        s.push((b'a' + (k % 26) as u8) as char);
        k /= 26;
        if k == 0 {
            return s;
        }
    }
}

#[test]
fn a_line_that_stands_out_is_never_folded_away() {
    // a test run: hundreds of `ok`, one `FAILED`, every name different
    let run: Vec<String> = (0..400).map(|k| format!("test parser::tests::case_{} ... ok", letters(k + 700))).collect();
    let failed = run[217].replace("... ok", "... FAILED");
    let text = run.join("\n").replacen(&run[217], &failed, 1);
    let s = squeeze(&text, true).into_owned();
    assert!(s.contains(&failed), "{s}");
    assert_eq!(s.matches("more lines of the same form").count(), 2, "{s}");
    // a log: one ERROR among INFO lines that all say something else
    let log: Vec<String> =
        (0..300).map(|k| format!("INFO handled request from {} in cache", letters(k + 900))).collect();
    let error = log[150].replace("INFO handled", "ERROR dropped");
    let text = log.join("\n").replacen(&log[150], &error, 1);
    let s = squeeze(&text, true).into_owned();
    assert!(s.contains(&error), "{s}");
    // a second kind of line, not news: past what the head holds, it folds with the rest
    let listing: Vec<String> = (0..600)
        .map(|k| format!("{} 1 owner staff {}", if k % 3 == 0 { "drwxr-xr-x" } else { "-rw-r--r--" }, letters(k)))
        .collect();
    let s = squeeze(&listing.join("\n"), true).into_owned();
    assert!(s.lines().count() <= 3 * SHAPE_HEAD + SHAPE_TAIL + 1, "{}", s.lines().count());
}

#[test]
fn a_carriage_return_writes_over_as_a_terminal_does() {
    // a shorter frame leaves what it does not cover, as a terminal shows it: nothing is lost
    assert_eq!(clean("error: the disk is full\rretrying"), "retryinghe disk is full");
    // a frame that erases the line first keeps only itself
    assert_eq!(clean("error: the disk is full\r\x1b[Kretrying"), "retrying");
    // a line ending in a carriage return and a line feed is one line
    assert_eq!(clean("one\r\ntwo\r\n"), "one\ntwo\n");
}

#[test]
fn a_sequence_cut_off_takes_nothing_past_its_line() {
    assert_eq!(clean("a\x1b[31\nkept line\n"), "a\nkept line\n");
    assert_eq!(clean("\x1b]0;title cut\nkept line\n"), "\nkept line\n");
    assert_eq!(clean("end\x1b"), "end");
}

#[test]
fn a_huge_cursor_move_stops_at_a_screen_edge() {
    // a move past any screen neither panics nor fills memory
    let right = clean("a\x1b[18446744073709551615Cx");
    assert!(right.len() < 2000 && right.starts_with('a') && right.ends_with('x'));
    let down = clean("a\x1b[4000000B\x1b[4000000Bx");
    assert!(down.lines().count() < 2000 && down.ends_with('x'));
    let column = clean("\x1b[4000000Gx");
    assert!(column.len() < 2000 && column.ends_with('x'));
    // the usual moves still work
    assert_eq!(clean("ab\x1b[3Cc"), "ab   c");
    assert_eq!(clean("a\x1b[2Bb"), "a\n\n b");
}

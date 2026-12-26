//! What the permission check takes for a read: commands that could run another program or write a file never pass.

use super::*;
use nexo_core::ToolKind;
use serde_json::json;

fn kind(c: &str) -> ToolKind {
    Bash.call_kind(&json!({ "command": c }))
}

fn all_ask(cs: &[&str]) {
    for c in cs {
        assert_eq!(kind(c), ToolKind::Exec, "{c}");
    }
}

fn all_read(cs: &[&str]) {
    for c in cs {
        assert_eq!(kind(c), ToolKind::Read, "{c}");
    }
}

#[test]
fn a_read_that_waits_on_a_command_that_is_not_one_is_no_read() {
    let kind = |cond: &str| Bash.call_kind(&json!({"command": "cat a", "wait_until": cond}));
    assert_eq!(kind("rm -rf x"), ToolKind::Exec);
    assert_eq!((kind("grep -q x a"), kind(" ")), (ToolKind::Read, ToolKind::Read));
}

#[test]
fn a_test_of_a_file_or_a_value_is_a_read_unless_it_could_run_something() {
    all_read(&["[ -e out.log ]", "test -s a", "[ ! -e a ] && [ a -nt b ]", "[ \"$x\" = y ]"]);
    all_ask(&[
        "[ -v 'a[$(touch x)]' ]",
        "test -v \"$x\"",
        "[ 'a[$(touch x)]' -eq 1 ]",
        "[ 'a[`touch x`]' -eq 1 ]",
        "[ \"$(touch x)\" ]",
        "[ \"${x@P}\" = a ]",
        "[ a > b ]",
        "[ -e a ] && rm a",
        // a file named `-v` and one named `a[$(touch x)]`
        "[ -* a* ]",
        "test ?v a*",
        r#"[ "${o:=-v}" "a[\$${e}(touch x)]" ]"#,
        r#"[ $e-v "a[\$$e(touch x)]" ]"#,
        r#"ls 'a[$(touch y)]'; [ "$e-v" "$_" ]"#,
        r#"ls 'a[$(touch y)]'; [ "$_" -eq 1 ]"#,
        r#"ls '[$(touch y)]'; [ "a$_" -eq 1 ]"#,
        "[ \"a$BASH_\\\nCOMMAND\" -eq 1 ]",
    ]);
}

#[test]
fn an_expansion_that_evaluates_or_assigns_is_not_a_read() {
    all_ask(&[
        r#"cat "${x:=a[\$(touch y)]}" "${HOME:x}""#,
        r#"cat "$[x]""#,
        "cat $[x]",
        r#"cat "${a[x]}""#,
        r#"cat "${!x}""#,
        r#"cat "${x@P}""#,
        r#"cat "${ touch y; }""#,
        "cat \"$\\\n(touch y)\"",
        "cat $\\\n(touch y)",
        "cat \"$\\\n\\\n{x:=y}\"",
    ]);
    all_read(&[
        r#"cat "$HOME/a" "${HOME}/b" "${x:-c}" "${x:0:7}""#,
        "grep '${x:=y}' f",
        r"grep '$[' f",
        r#"grep "\${x:=y}" f"#,
    ]);
}

#[test]
fn a_command_behind_a_quote_the_shell_reads_another_way_is_not_a_read() {
    all_ask(&[
        r#"cat "${x:-"'"}" ; touch y ; cat "${x:-"'"}""#,
        r#"cat "${x:-\}"'"}" ; touch y ; cat "'""#,
        r"cat $$'\' ; touch y ; cat '\'",
    ]);
    all_read(&[r#"cat "${x:-a}" "it's" /tmp/a"#]);
}

#[test]
fn a_variable_in_a_sed_script_is_not_a_read() {
    all_ask(&[
        r#"ls 'x/e touch y #'; sed -n "/$_/p" f"#,
        r#"sed -n "/$x/p" f"#,
        r#"sed -n -e "/$x/p" f"#,
        "sed -n -e/$x/p f",
        "sed -n --expression=$x f",
        // empty, it leaves the next word as the script
        "sed -n $p 'w out'",
        "sed -n -- $p 'w out'",
        "sed -n -e $p 'w out'",
    ]);
    all_read(&[
        r#"sed -n 1p "$f""#,
        "sed -n -e 1p $DIR/f",
        "sed -n -- 1p $f",
        r#"sed -n "\$p" f"#,
        r#"sed -n '/^a$/,$p' "$HOME/f""#,
    ]);
}

#[test]
fn an_option_that_a_variable_hides_is_not_a_read() {
    all_ask(&[
        "find . $e-delete",
        "find . ${e}-delete",
        "find . \"$e\"\"$f\"-delete",
        "find . -del${e}ete",
        "find .$IFS-delete",
        "ls -- -delete; find . $_",
        "rg $e--pre=sh x",
        r#"rg "${x:---pre=sh}" f"#,
        "sed -n p $e-i f",
        "git log $e--output=f",
        "file $e-C f",
        "ls '. -delete'; find ./$_",
        "find . -name x$PS4-delete",
        "find . -name x$PS4$e-delete",
        "find . -name x$PS4\"$e-delete\"",
        "find . $BASH_EXECUTION_STRING",
        "find . -delete$e",
        r#"find . "${x%a}""#,
        r#"rg -"$e"-pre=sh x"#,
        r#"rg --pre$e sh x"#,
        "rg --$e x",
        r#"rg "-i${x:-z}" x a.gz"#,
        r#"git log "--format=%${x:-GS}""#,
        r#"git log --format=%$e'GS'"#,
        "nexo dbg -s $x regs attach 1",
        "find . x$PS2-delete",
    ]);
    all_read(&[
        r#"rg x "${DIR:-src}" "${T:-}""#,
        "rg '$foo->bar' src",
        "rg '^a$|^-b$' src",
        r#"rg "a$|b$" src"#,
        r#"git log -n 5 origin/$c "v$a..$b""#,
        r#"find "$HOME/log-$n-old" "src/$f.ts" $DIR/src"#,
        r#"find "$HOME" -name x"#,
        r#"find "$HOME/src" "${PWD}/a-b" -type f"#,
        "rg 'x$' src",
        "rg '$' f",
        "rg -n '$HOME' src",
        "sed -n '$p' f",
        "sed -n '5,$p' f",
    ]);
}

#[test]
fn a_sed_command_hidden_after_a_regex_address_is_not_a_read() {
    all_ask(&[
        "sed -n '/./e touch pwned #/p' f.txt",
        "sed -n '/x/w out.txt' f.txt",
        "sed -n '/x/W out.txt' f.txt",
        "sed -n '/a\\/e touch x #/p' f.txt",
        "sed -n '/x\\/p' f.txt",
        "sed -n $'/x\\nw out\\n/p' f.txt",
        "sed -n '/a/,/b/,/c/p' f.txt",
    ]);
    all_read(&[
        "sed -n '/fn main/p' f.rs",
        "sed -n '/a/,/b/p' f.rs",
        "sed -n '5,/end/p' f.rs",
        "sed -n -E '/x+|y/p' f",
    ]);
}

#[test]
fn every_sed_script_is_judged_and_a_script_file_is_not_a_read() {
    all_ask(&[
        "sed -n -e p -e 'w W.txt' f.txt",
        "sed -n -e 1p -e '1W out' f.txt",
        "sed -n --expression='w out' 5p",
        "sed -n --expression 'w out' 5p",
        "sed -n -e'w out' 5p",
        "sed -n --expr='w out' 5p",
        "sed -n -f 1p f.txt",
        "sed -n --file=x.sed 5p",
        "sed -n 's/a/b/w out' f.txt",
        "sed -n 's/a/b/e' f.txt",
        "sed -n 's/a/b/p' f.txt",
        "sed -n '1e touch x' f.txt",
        "sed -n 1p f.txt -i",
        "sed -n -s -i 1p f.txt",
        // a later option after the script: sed without reordering (BSD, or POSIXLY_CORRECT) takes the first word
        // as the script, the others as files
        "sed -n 'w out' -e 1p",
        "sed -n 1p -i -- f.txt",
        "sed -n -e",
        "sed -n",
    ]);
    all_read(&[
        "sed -n -e 1p -e 5p f.txt",
        "sed -n --expression=1p f.txt",
        "sed -n -e10,20p f.txt",
        "sed --quiet '$p' f.txt",
        "sed -n p f.txt",
        "sed -n -- 5p -f.txt",
        "sed -n -s 1p a b",
    ]);
}

#[test]
fn rg_that_runs_a_preprocessor_or_any_other_program_is_not_a_read() {
    all_ask(&[
        "rg --pre sh x s.txt",
        "rg --pre=sh x s.txt",
        "rg --pre-glob '*.pdf' x",
        "rg --pre-glob=*.pdf x",
        "rg --hostname-bin sh x",
        "rg --hostname-bin=./h x",
        "rg -z x a.gz",
        "rg -iz x a.gz",
        "rg --search-zip x a.gz",
        "rg -n x . | rg --pre sh y",
    ]);
    all_read(&[
        "rg -n x src",
        "rg --pretty x",
        "rg -p x",
        "rg --no-search-zip x",
        "rg -g '*.rs' -i x",
        "rg -l x | head",
    ]);
}

#[test]
fn file_that_writes_a_compiled_magic_or_unpacks_through_other_programs_is_not_a_read() {
    all_ask(&[
        "file -C -m magic",
        "file --compile -m magic",
        "file --comp -m magic",
        "file -z a.gz",
        "file -bZ a.gz",
        "file --uncompress a.gz",
        "file --uncompress-noreport a.gz",
        "file -p a",
        "file --preserve-date a",
    ]);
    all_read(&["file a.out", "file -b --mime-type a", "file -L a"]);
}

#[test]
fn programs_that_run_others_stay_out_of_the_reads() {
    all_ask(&[
        "find . -name x -exec sh -c 'touch y' \\;",
        "find . -execdir touch y \\;",
        "find . -ok rm {} \\;",
        "find . -fprint out.txt",
        "find . -fls out.txt",
        "cat x | xargs rm",
        "ls | xargs -I{} cat {}",
        "awk 'BEGIN { system(\"touch x\") }'",
        "awk '{ print > \"out\" }' f",
        "less f",
        "LESSOPEN='|sh %s' less f",
        "man -P 'sh -c id' ls",
        "git -c core.pager=sh log",
        "git -c core.sshCommand=sh log",
        "git --exec-path=. log",
        "git log --ext-diff -p",
        "git diff --output=out.txt",
        "git log --show-signature -1",
        "git log --format=%G? -1",
        "GIT_EXTERNAL_DIFF=sh git diff",
        "PAGER=sh git log",
    ]);
    all_read(&["git log --oneline -5", "git diff --stat", "git show HEAD:a.rs", "git status --short"]);
}

#[test]
fn only_a_redirect_to_dev_null_itself_is_dropped() {
    all_ask(&[
        "cat a >/dev/nullx",
        "cat a > /dev/nullx",
        "cat a 2>/dev/null.d",
        "cat a &>/dev/nullx",
        "cat a >/dev/null >out",
        "cat a >out 2>&1",
        "cat a 1>&2",
        // in the middle of the words: only a redirect after them is dropped
        "cat >/dev/null a",
        "cat 2>&1 a",
    ]);
    all_read(&[
        "cat a >/dev/null",
        "cat a 2>/dev/null",
        "cat a &>/dev/null",
        "cat a >>/dev/null",
        "cat a >/dev/null 2>&1",
        "grep x a 2>/dev/null | head",
    ]);
    // the text of a word is never touched: a quoted `>/dev/null` is what grep looks for
    assert_eq!(
        command_words("grep '2>&1 >/dev/null' f"),
        Some(vec![vec!["grep".into(), "2>&1 >/dev/null".into(), "f".into()]])
    );
    assert_eq!(command_words("ls x 2>/dev/null"), Some(vec![vec!["ls".into(), "x".into()]]));
}

#[test]
fn a_locale_string_is_not_a_read_because_its_word_depends_on_the_shell() {
    // bash drops the `$` of `$".."` (`--pre`, `-i`), a plain sh keeps it (`$--pre`)
    all_ask(&[r#"rg x $"--pre" sh f"#, r#"sed -n 1p $"-i" f"#, r#"cat $"a""#]);
    all_read(&[r#"grep '$"x"' f"#, r#"cat "$" a"#]);
}

#[test]
fn a_control_escape_in_an_ansi_c_string_does_not_hide_the_command_after_it() {
    all_ask(&[r"cat $'\c' ; touch pwned ; '\'"]);
    // only `\n \r \t \\ \' \"` are plain in a `$'..'`
    all_ask(&[r"grep $'\c\'x' f"]);
    all_read(&[r#"grep $'a\tb\n\\\"' f"#, r"grep -c $'\r' f"]);
    // dash has no `$'..'`: there the `'` after a backslash closes, and what follows runs
    all_ask(&[r"cat $'\' ; touch y ; cat '\'", r"grep $'it\'s' f"]);
}

#[test]
fn a_line_is_a_read_only_when_every_word_is_plain() {
    all_read(&[
        r#"cat "$HOME/a""#,
        "cat src/$f.rs",
        r#"cat "$D/$f.txt""#,
        r#"grep x "$f""#,
        "ls $DIR/src ${DIR}/src",
        "rg -n '$HOME' src",
        r#"rg "foo$" src"#,
        "rg '$foo->bar'",
        "sed -n '5,$p' f",
        r#"find "$HOME" -name x"#,
        r#"[ -e "$f" ]"#,
        r#"rg x "${DIR:-src}" "${x:0:7}""#,
    ]);
    all_ask(&[
        // bash ends the string at a `\0` and reads `\455` as `-`: both delete the file
        r"find f -name victim $'-delete\0x'",
        r"find f -name victim $'\455delete'",
        r"cat $'\x61'",
        r#"cat "$x-b""#,
        r#"cat "$x$y""#,
        "rg -A$N x src",
        r#"git log --since="$D""#,
        r#"cat "${a[@]}""#,
        r#"cat "${#x}" "#,
        r#"cat "${x//a/b}""#,
        r#"cat "${x%.rs}""#,
        r#"cat "${f#"$d"/}""#,
        r#"cat "${x:y:7}""#,
        "cat $1",
        "cat /tmp/$$",
        r#"cat "$@""#,
        "ls $_",
        "ls a$IFS",
        "ls a$PS4",
        "ls a$BASH_COMMAND",
    ]);
}

#[test]
fn a_command_line_for_powershell_is_never_a_read() {
    // PowerShell takes curly quotes for quotes: rg gets `--pre sh` as options, where sh sees one pattern
    let curly = "rg 'x\u{2019} --pre sh \u{2018}y' f";
    assert!(looks_only_in("sh", curly) && looks_only_in("bash", "cat a > /dev/null"));
    for c in [curly, "cat a", "cat a > /dev/null", "git status"] {
        assert!(!looks_only_in("powershell", c), "{c}");
    }
}

#[test]
fn a_debugger_write_asks_whatever_the_line_redirects_or_substitutes() {
    for c in ["nexo dbg attach 1234 >/dev/nullx", "nexo dbg attach 1234 > out.txt", "nexo dbg attach $(pidof prog)"] {
        assert!(dbg_changes(c), "{c}");
    }
    assert!(!dbg_changes("nexo dbg regs 2>/dev/null"));
}

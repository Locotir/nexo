//! The shell-word reading the rules lean on: simple commands, words, wrappers, code-running forms.

/// The simple commands of a shell line, split on `;`, `&&`, `||`, `|`, `&`, newlines and parentheses
/// outside quotes, and whether it is more than the parser can vouch for: a substitution (`$(..)`,
/// backticks, `<(..)`) that runs something else, a `$'..'`, a word it cannot know (`$".."`, `${x@P}`), a quote
/// left open or inside a `"${..}"`, an expansion that evaluates, or a redirection that writes a file other than
/// `/dev/null`. With `subst` the substitutions are split out as commands too (for deny rules).
pub(super) fn simple_commands(cmd: &str, subst: bool) -> (Vec<String>, bool) {
    split(cmd, subst, nexo_core::shell::lex)
}

/// One way to read a line: `lex`, `lex_flat` or `lex_posix`.
type Reader = fn(&str, bool) -> nexo_core::shell::Lexed;

/// [`simple_commands`] as `lex` reads the line.
fn split(cmd: &str, subst: bool, lex: Reader) -> (Vec<String>, bool) {
    use nexo_core::shell::{End, Redirect};
    let lx = lex(cmd, false);
    let mut complex =
        !lx.substs.is_empty() || lx.ansi || lx.unknown || lx.evaluates || lx.open_quote || lx.braced_quote;
    let mut parts: Vec<String> = Vec::new();
    let push = |parts: &mut Vec<String>, text: String| {
        let t = text.trim();
        if !t.is_empty() {
            parts.push(t.to_string());
        }
    };
    let harmless = |r: &Redirect| -> bool {
        if r.op.starts_with('>') || r.op.starts_with('&') {
            r.raw_target == "/dev/null" || r.dup
        } else {
            r.op != "<>"
        }
    };
    let mut from: Option<usize> = None;
    let mut s = 0;
    let mut bodies: Vec<(String, String)> = Vec::new();
    for c in &lx.cmds {
        for r in &c.redirects {
            complex |= !harmless(r);
        }
        if let Some(h) = &c.heredoc {
            if let Some(b) = &h.body {
                bodies.push((b.clone(), h.delim.clone()));
            }
        }
        let start = from.take().unwrap_or(c.span.start);
        if subst && c.before.is_some() {
            // the text starts inside a quote, so the words are written out again
            s += usize::from(c.end == End::Subst);
            push(&mut parts, join_quoted(&c.whole()));
        } else if c.end == End::Subst {
            let sub = lx.substs[s];
            s += 1;
            if subst {
                push(&mut parts, lx.text(start..c.span.end));
            } else if sub.backtick || sub.quoted {
                from = Some(start);
                continue;
            } else {
                push(&mut parts, lx.text(start..c.span.end + 1));
            }
        } else {
            push(&mut parts, lx.text(start..c.span.end));
        }
        if c.end == End::Newline {
            for (b, d) in bodies.drain(..) {
                let (p, cx) = split(&b, subst, lex);
                parts.extend(p);
                complex |= cx;
                parts.push(d);
            }
        }
    }
    (parts, complex)
}

/// The words of a simple command as the program receives them: quotes and backslashes removed,
/// `$'..'` decoded, redirections (`2>/dev/null`, `> out`) left out. It is the shared lexer's reading, so
/// the rules and the read-only check see the same words: `$"rm"` is `rm` (bash drops the `$`; a line
/// with one never passes an allow rule, see `simple_commands`) and `$'\c'` ends where bash ends it.
pub(super) fn words(s: &str) -> Vec<String> {
    nexo_core::shell::lex(s, false).cmds.into_iter().flat_map(|c| c.words).collect()
}

/// `rm` of `/bin/rm`.
pub(super) fn basename(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

pub(super) use nexo_core::shell::is_assignment;

/// The simple commands of `cmd` for deny rules: each as written, and as the program it runs sees it
/// (wrappers like `sudo`, `env` and `nice` skipped, `/bin/rm` as `rm`), and the scripts handed to a
/// shell (`bash -c '..'`, `eval`, `env -S`) taken apart the same way.
pub(super) fn deny_forms(cmd: &str, depth: usize, out: &mut Vec<String>) -> bool {
    forms(cmd, depth, out, false)
}

/// The simple commands of a line that only looks, each as written and as its words: read the way the check that
/// called it a read does (`command_words`), so a comment is no command and an apostrophe in it opens no quote.
pub(super) fn read_forms(cmd: &str) -> Vec<String> {
    use nexo_core::shell::{lex, lex_posix};
    let mut out = Vec::new();
    for lx in [lex(cmd, true), lex_posix(cmd, true)] {
        for c in lx.cmds.iter().filter(|c| !c.words.is_empty()) {
            out.extend([lx.text(c.span.clone()).trim().to_string(), c.words.join(" ")]);
        }
    }
    out
}

/// The forms the hard floor looks at: the line, then each simple command as written and as its program sees it
/// (wrappers and shell keywords skipped), with the words quoted again so a `;` inside a quoted word does not
/// split into a second command the line never ran.
pub(super) fn floor_forms(cmd: &str) -> Vec<String> {
    let mut out = vec![cmd.to_string()];
    forms(cmd, 0, &mut out, true);
    out
}

/// The words joined back into a line that reads as the same words.
fn join_quoted(ws: &[String]) -> String {
    let safe = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_alphanumeric() || "_-./=~:@%+,*?$".contains(c));
    let one = |w: &String| if safe(w) { w.clone() } else { format!("'{}'", w.replace('\'', r"'\''")) };
    ws.iter().map(one).collect::<Vec<_>>().join(" ")
}

fn forms(cmd: &str, depth: usize, out: &mut Vec<String>, quote: bool) -> bool {
    // A word the lexer cannot know (a locale string `$"rm"`, which bash may even translate through a catalog, a
    // `${x@P}`, a `$'rm\0'`, a quote left open, a broken heredoc) can be any program. The line is reported as
    // unknowable and a deny rule takes it as a match: it denies, it never lets the line through by default.
    use nexo_core::shell::{lex, lex_flat, lex_posix};
    let readings = [lex(cmd, false), lex_flat(cmd, false)];
    let mut unknown = readings.iter().any(|l| l.unknown || l.open_quote || l.bad_heredoc);
    // a plain sh runs nothing of a line that leaves a quote open to it (`echo $'it\'s'`)
    let plain = lex_posix(cmd, false);
    unknown |= plain.unknown || plain.bad_heredoc;
    let (mut parts, _) = simple_commands(cmd, true);
    // a `"$(..)"` or `"${..}"` whose end is mistaken would hide what follows it, and a `$'..'` where the shell has none
    const OTHERS: [Reader; 2] = [lex_flat, lex_posix];
    let mut seen: std::collections::HashSet<String> = parts.iter().cloned().collect();
    for read in OTHERS {
        parts.extend(split(cmd, true, read).0.into_iter().filter(|p| seen.insert(p.clone())));
    }
    for p in parts {
        // and it would hide the program among the words of its own command
        let mut views = vec![words(&p)];
        for read in OTHERS {
            let ws: Vec<String> = read(&p, false).cmds.into_iter().flat_map(|c| c.words).collect();
            if !views.contains(&ws) {
                views.push(ws);
            }
        }
        out.push(p);
        for ws in views {
            let (ws, scripts, hidden) = unwrap_command(ws);
            unknown |= hidden;
            if !ws.is_empty() {
                out.push(if quote { join_quoted(&ws) } else { ws.join(" ") });
            }
            if depth < 4 {
                for s in scripts {
                    unknown |= forms(&s, depth + 1, out, quote);
                }
            } else {
                unknown |= !scripts.is_empty();
            }
        }
    }
    unknown
}

/// The command under its wrappers, its program as a bare name, the scripts it hands a shell, and whether it
/// runs a shell script this cannot read in full (an `osascript` call that builds its command at run time).
pub(super) fn unwrap_command(ws: Vec<String>) -> (Vec<String>, Vec<String>, bool) {
    let mut scripts = Vec::new();
    let mut hidden = false;
    let mut i = 0;
    loop {
        while ws.get(i).is_some_and(|w| is_assignment(w) || is_shell_keyword(w)) {
            i += 1;
        }
        let Some(w) = ws.get(i) else { break };
        let name = basename(w);
        // options of each wrapper that take a value
        let takes: &[&str] = match name {
            "command" | "builtin" | "nohup" | "time" => &[],
            "exec" => &["-a"],
            "nice" => &["-n", "--adjustment"],
            "sudo" => &["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-T", "-U", "--user", "--group", "--chdir"],
            "doas" => &["-u", "-C"],
            // macOS wrappers that run the program after them: `caffeinate -i rm`, `arch -arm64 rm`, `xcrun rm`
            "caffeinate" => &["-t", "-w"],
            "arch" => &["-arch", "-e", "-d"],
            "xcrun" => &["--sdk", "-sdk", "--toolchain", "-toolchain"],
            "sandbox-exec" => &["-f", "-p", "-n", "-D"],
            "env" => &["-u", "-C", "--unset", "--chdir"],
            _ => break,
        };
        let env = name == "env";
        i += 1;
        while let Some(o) = ws.get(i) {
            if !o.starts_with('-') {
                break;
            }
            i += 1;
            if o == "--" {
                break;
            }
            if env && (o == "-S" || o == "--split-string") {
                scripts.extend(ws.get(i).cloned());
                i += 1;
            } else if let Some(s) = o.strip_prefix("--split-string=").or(o.strip_prefix("-S")).filter(|_| env) {
                scripts.push(s.to_string());
            } else if takes.contains(&o.as_str()) {
                i += 1;
            }
        }
    }
    let mut ws = ws.into_iter().skip(i).collect::<Vec<_>>();
    if let Some(first) = ws.first_mut() {
        *first = basename(first).to_string();
    }
    match ws.first().map(String::as_str) {
        Some("sh" | "bash" | "zsh" | "dash" | "ksh" | "mksh" | "ash" | "fish") => {
            let mut c = false;
            for w in &ws[1..] {
                if w.starts_with('-') && !w.starts_with("--") {
                    c |= w.contains('c');
                } else if w.starts_with('-') || w.starts_with('+') {
                    continue;
                } else {
                    if c {
                        scripts.push(w.clone());
                    }
                    break;
                }
            }
        }
        Some("eval") => scripts.push(ws[1..].join(" ")),
        // `osascript -e 'do shell script "rm x"'` hands the quoted text to a shell
        Some("osascript") => {
            for w in &ws[1..] {
                hidden |= nexo_core::shell::osascript_scripts(w, &mut scripts);
            }
        }
        _ => {}
    }
    (ws, scripts, hidden)
}

/// A simple command whose options make its program run other code or delete what it finds, so an
/// allow rule for the program does not cover it: `git -c alias.x='!sh'`, `find -exec`, `xargs`,
/// `env -S`. For `git`, `find` and `env` that is judged with every variable unset too (`find . $e-delete`), and
/// an expansion that is no plain variable counts as such an option.
pub(super) fn runs_code(part: &str) -> bool {
    nexo_core::shell::lex(part, false).cmds.iter().any(|c| code_in(&c.words, c.odd) || code_in(&c.words_unset(), c.odd))
}

fn code_in(ws: &[String], odd: bool) -> bool {
    let mut it = ws.iter().map(String::as_str).skip_while(|w| is_assignment(w));
    let Some(prog) = it.next() else { return false };
    let rest: Vec<&str> = it.collect();
    match basename(prog) {
        "git" | "find" | "env" if odd => true,
        "git" => {
            // options before the subcommand: `-c` and `--config-env` set config, which can name programs
            let mut global = rest.iter();
            while let Some(w) = global.next() {
                if !w.starts_with('-') {
                    break;
                }
                if w.starts_with("-c") || w.starts_with("--config-env") {
                    return true;
                }
                if matches!(*w, "-C" | "--git-dir" | "--work-tree" | "--namespace" | "--super-prefix") {
                    global.next();
                }
            }
            const RUNS: &[&str] = &["--exec-path", "--upload-pack", "--receive-pack", "--exec", "--extcmd"];
            rest.iter().any(|w| RUNS.contains(&w.split('=').next().unwrap_or(w)))
        }
        "find" => rest.iter().any(|w| {
            matches!(
                *w,
                "-exec" | "-execdir" | "-ok" | "-okdir" | "-delete" | "-fprint" | "-fprint0" | "-fprintf" | "-fls"
            )
        }),
        "xargs" => true,
        "env" => rest.iter().take_while(|w| w.starts_with('-') || is_assignment(w)).any(|w| {
            w.starts_with("--split-string") || (w.starts_with('-') && !w.starts_with("--") && w.contains('S'))
        }),
        _ => false,
    }
}

/// A word that only opens a compound command (`do rm -rf x`, `then ...`, `{ ...`), so the program is the next one.
fn is_shell_keyword(w: &str) -> bool {
    matches!(w, "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" | "{")
}

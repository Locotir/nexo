//! Rule matching: the `tool(glob)` syntax, a call's target, and `rule_matches`.

use std::path::Path;

use globset::{Glob, GlobBuilder, GlobMatcher};
use nexo_core::tool::ToolKind;
use serde_json::Value;

use super::bash::{deny_forms, read_forms, runs_code, simple_commands};
use super::paths::{lexical, no_link_inside, path_forms, real_forms, resolved_pattern};

/// `name` and the pattern of `name(pattern)`.
pub(super) fn split_rule(rule: &str) -> (&str, Option<&str>) {
    let rule = rule.trim();
    match rule.find('(') {
        Some(i) if rule.ends_with(')') => (rule[..i].trim(), Some(&rule[i + 1..rule.len() - 1])),
        _ => (rule, None),
    }
}

pub(super) fn glob(pattern: &str) -> Option<GlobMatcher> {
    build_glob(pattern, false)
}

/// A glob over file names: on macOS and Windows the volume folds case, so `.GIT` is `.git` and the rule must see it.
/// Command patterns never fold: `git branch -d *` must not cover `-D`.
pub(super) fn path_glob(pattern: &str) -> Option<GlobMatcher> {
    build_glob(pattern, nexo_core::paths::FOLD_CASE)
}

pub(super) fn build_glob(pattern: &str, fold: bool) -> Option<GlobMatcher> {
    GlobBuilder::new(pattern)
        .literal_separator(false)
        .case_insensitive(fold)
        .build()
        .ok()
        .map(|g: Glob| g.compile_matcher())
}

/// The pattern that matches `text` and nothing else.
pub(super) fn spelled(text: &str) -> String {
    // a backslash escapes in a pattern, but not on Windows
    globset::escape(&if cfg!(windows) { text.to_string() } else { text.replace('\\', r"\\") })
}

/// `line` with each run of spaces that only sets words apart as one space. One inside quotes or after a backslash is
/// part of a word and stays: `rm 'x  y'` is not `rm 'x y'`.
fn spaces_joined(line: &str) -> String {
    // a `\'` does not close such a string: left as it is
    if line.contains("$'") {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let (mut quote, mut gap) = (None, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if quote.is_none() && c.is_whitespace() {
            gap = true;
            continue;
        }
        if std::mem::take(&mut gap) {
            out.push(' ');
        }
        out.push(c);
        match (quote, c) {
            (None | Some('"'), '\\') => out.extend(chars.next()),
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
    }
    out
}

/// What a call acts on: the command for exec tools, the path for file tools,
/// the host for network tools, nothing for the rest.
pub fn target_of(kind: ToolKind, args: &Value) -> Option<String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
    match kind {
        ToolKind::Exec => s("command").or_else(|| s("cmd")).or_else(|| s("script")),
        ToolKind::Read | ToolKind::Write | ToolKind::Search => s("path")
            .or_else(|| s("file_path"))
            .or_else(|| s("file"))
            .or_else(|| s("directory"))
            .or_else(|| s("dir"))
            .or_else(|| nexo_core::tool::call_paths(args).into_iter().next()),
        ToolKind::Network => s("url").or_else(|| s("uri")).and_then(|u| host_of(&u)),
        _ => None,
    }
}

/// `docs.rs` out of `https://user@docs.rs:443/tokio?x`, lower case; `None` for what has no host.
pub fn host_of(url: &str) -> Option<String> {
    // parsed as web_fetch parses it, so a rule and the fetch agree on the host
    let host = url::Url::parse(url.trim()).ok()?.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Which hidden values a call puts back and where (see `nexo_core::secrets`), in words for the person: None for a call
/// with none, for a tool that only looks at local files, and for an edit that leaves them in the file they are in.
pub fn hidden_goes(tool: &str, server: Option<&str>, args: &Value, cwd: &Path) -> Option<String> {
    use nexo_core::secrets;
    // a look at local files (`grep` for where a key is used) takes the value nowhere
    let looks = server.is_none() && matches!(tool, "read" | "grep" | "glob" | "ls");
    if looks || !secrets::acts(tool, server.is_some()) {
        return None;
    }
    let kinds = secrets::kinds(args);
    if kinds.is_empty() || secrets::stays_in_file(tool, args, cwd) {
        return None;
    }
    let steps = args.get("steps").and_then(Value::as_array).into_iter().flatten();
    let url = |v: &Value| v.get("url").or(v.get("uri")).and_then(Value::as_str).map(str::to_string);
    let mut to: Vec<String> =
        std::iter::once(args).chain(steps).filter_map(url).map(|u| host_of(&u).unwrap_or(u)).collect();
    to.dedup();
    let files = nexo_core::tool::call_paths(args);
    let to = match (server, tool) {
        (Some(s), _) => format!("the MCP server {s}"),
        _ if !to.is_empty() => to.join(", "),
        (_, "browser") => "the page open in the browser".into(),
        (_, "bash") => "this command".into(),
        _ if !files.is_empty() => files.join(", "),
        _ => format!("this `{tool}` call"),
    };
    Some(format!("puts a hidden value ({}) into {to}", kinds.join(", ")))
}

/// A rule with a pattern narrower than "everything" (`read(.env)`, not `read` or `read(**)`).
pub(super) fn names_a_path(rule: &str) -> bool {
    split_rule(rule).1.map(str::trim).is_some_and(|p| !matches!(p, "" | "*" | "**" | "**/*" | "/**" | "/**/*"))
}

pub fn rule_matches(rule: &str, tool: &str, kind: ToolKind, args: &Value, cwd: &Path) -> bool {
    rule_matches_as(rule, tool, kind, args, cwd, false)
}

/// `deny`: a command matches when any simple command in it does; otherwise (an allow rule) every one must.
pub fn rule_matches_as(rule: &str, tool: &str, kind: ToolKind, args: &Value, cwd: &Path, deny: bool) -> bool {
    let (name, pattern) = split_rule(rule);
    let name_ok = name == tool || (name.contains('*') && glob(name).map(|g| g.is_match(tool)).unwrap_or(false));
    if !name_ok {
        return false;
    }
    // a rule for the workflow tool covers saved workflows, never text the model wrote: that asks every time
    if tool == "workflow" && !deny && args.get("inline").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()) {
        return false;
    }
    let Some(pattern) = pattern else { return true };
    let pattern = pattern.trim();
    // `workflow(find-bugs@<32 hex>)`: one saved workflow as its file is now. The turn put that subject in the call
    // before asking; a call without one (the file does not load) matches no pattern but `*`.
    if tool == "workflow" {
        let subject = args.get(crate::workflow::tool::PIN).and_then(Value::as_str);
        let hit = |c: &str| glob(pattern).is_some_and(|g| g.is_match(c));
        // a rule that denies also covers the name alone
        return pattern == "*"
            || pattern.is_empty()
            || subject.is_some_and(hit)
            || (deny && hit(args.get("name").and_then(Value::as_str).unwrap_or("")));
    }
    if pattern == "*" || pattern.is_empty() {
        return true;
    }
    let Some(g) = glob(pattern) else { return false };
    // a command that only looks is still a command to the rule that denies it (`bash(cat *)`)
    let looks = deny && tool == "bash" && kind == ToolKind::Read;
    let kind = if looks { ToolKind::Exec } else { kind };
    match (kind, target_of(kind, args)) {
        (ToolKind::Exec, Some(cmd)) => {
            let one = |c: &str| {
                let joined =
                    if deny { c.split_whitespace().collect::<Vec<_>>().join(" ") } else { spaces_joined(c.trim()) };
                g.is_match(c) || g.is_match(joined)
            };
            let cmd = cmd.trim();
            if looks {
                // its words are known, or it would not be a read: a rule has to name one of its commands
                return one(cmd) || read_forms(cmd).iter().any(|p| one(p));
            }
            if deny {
                // each simple command also as the program would see it: quotes gone, wrappers
                // (`sudo`, `env`, ...) skipped, `/bin/rm` as `rm`, and `bash -c '...'` read inside
                let mut forms = Vec::new();
                let unknown = deny_forms(cmd, 0, &mut forms);
                return unknown || one(cmd) || forms.iter().any(|p| one(p));
            }
            // the line word for word, whatever the parser makes of it: the person saw all of it
            if pattern == spelled(cmd) {
                return true;
            }
            let (parts, complex) = simple_commands(cmd, false);
            if pattern.contains([';', '&', '|', '\n', '`', '$']) {
                // the rule spells the compound out itself; a line break read as a space could hide a second command
                // (`a; b # c` is not `a; b #`, then `c`)
                g.is_match(cmd) || (!cmd.contains('\n') && one(cmd))
            } else {
                !complex && !parts.is_empty() && parts.iter().all(|p| one(p) && !runs_code(p))
            }
        }
        (ToolKind::Read | ToolKind::Write | ToolKind::Search, Some(p)) => {
            // a rule written with `\` on Windows reads as one with `/`
            let pattern = pattern.replace('\\', "/");
            let g = path_glob(&pattern).unwrap_or(g);
            let (written, real) = (path_forms(&p, cwd), real_forms(&p, cwd));
            let hit = |forms: &[String]| forms.iter().any(|f| g.is_match(f));
            // the resolved path also meets the rule with its own folder resolved
            let g_real = resolved_pattern(&pattern).and_then(|r| path_glob(&r));
            let hit_real = hit(&real) || g_real.is_some_and(|gr| real.iter().any(|f| gr.is_match(f)));
            // a link does not carry an allow rule to where it points; a deny rule sees both
            if deny {
                hit(&written) || hit_real
            } else {
                hit(&written) && (hit_real || no_link_inside(&p, cwd))
            }
        }
        // `web_fetch(*.github.com)` also covers `github.com` itself
        (ToolKind::Network, Some(host)) => {
            g.is_match(&host) || pattern.strip_prefix("*.").is_some_and(|bare| bare.eq_ignore_ascii_case(&host))
        }
        (ToolKind::Network, None) => false,
        (_, _) => g.is_match(tool),
    }
}

/// The local paths a network tool call names: a `file://` URL or a bare path in `url`/`uri` (a browser
/// opens an existing local file as a page), and each path in the `value` of an `upload`, also inside the `steps` of
/// a `batch`. Web addresses name none.
pub(crate) fn local_targets(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    collect_local(args, &mut out, 0);
    out
}

/// The paths an `upload` names, one a line.
fn uploads(value: &str) -> impl Iterator<Item = String> + '_ {
    value.lines().map(|p| p.trim().to_string()).filter(|p| !p.is_empty())
}

/// The folders an `upload` of the call names: whatever is in them goes along, keys too.
pub(super) fn uploaded_folders(args: &Value, cwd: &Path) -> Vec<String> {
    let steps = args.get("steps").and_then(Value::as_array).into_iter().flatten();
    std::iter::once(args)
        .chain(steps)
        .filter(|a| a.get("action").and_then(Value::as_str).is_some_and(|x| x.trim() == "upload"))
        .filter_map(|a| a.get("value")?.as_str())
        .flat_map(uploads)
        .filter(|p| lexical(p, cwd).is_dir())
        .collect()
}

fn collect_local(args: &Value, out: &mut Vec<String>, depth: usize) {
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
    for url in [s("url"), s("uri")].into_iter().flatten() {
        // `view-source:file:///...` shows the file as a page too: judge the address behind the prefix
        let mut url = url;
        while url.get(..12).is_some_and(|p| p.eq_ignore_ascii_case("view-source:")) {
            url = url[12..].trim_start();
        }
        if url.is_empty() {
            continue;
        }
        match url::Url::parse(url) {
            // an address that names no local path here (a drive-less path on Windows, another host on Unix) is judged by
            // its own path: failing open would let a key file through
            Ok(u) if u.scheme() == "file" => out.push(
                u.to_file_path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| unescaped(u.path())),
            ),
            // `C:\keys\id_rsa` parses with the drive letter as its scheme
            Ok(u) if u.scheme().len() == 1 => out.push(url.to_string()),
            Ok(_) => {}
            // no scheme: the browser takes a path that exists as a file page
            Err(_) => out.push(url.to_string()),
        }
    }
    if s("action") == Some("upload") {
        out.extend(s("value").into_iter().flat_map(uploads));
    }
    if depth == 0 {
        for step in args.get("steps").and_then(Value::as_array).into_iter().flatten() {
            collect_local(step, out, depth + 1);
        }
    }
}

/// `%XX` escapes turned back into bytes, so a path read from an address is judged as it is spelled on disk.
fn unescaped(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c))) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            _ => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

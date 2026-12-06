//! What changed in an update: the commit subjects between two builds, sorted by their first word into a few
//! short groups (`Fixes`, `New`, `Faster`), like `omz update` but a screen at most. Asked from GitHub's compare
//! API with a 2 s bound; when that fails only the address of the full list is printed, never an error.

use super::*;

/// A group a commit subject falls in; `Skip` is housekeeping (docs, CI, tests, moves) nobody needs after an
/// update, `Other` is counted in the "…and M more" line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    Fixes,
    New,
    Faster,
    Other,
    Skip,
}

/// The groups as printed, in order.
const SHOWN: [(Group, &str); 3] = [(Group::Fixes, "Fixes"), (Group::New, "New"), (Group::Faster, "Faster")];

/// First word (lower case) or conventional prefix → group.
const WORDS: &[(&str, Group)] = &[
    ("fix", Group::Fixes),
    ("fixes", Group::Fixes),
    ("fixed", Group::Fixes),
    ("stop", Group::Fixes),
    ("keep", Group::Fixes),
    ("avoid", Group::Fixes),
    ("guard", Group::Fixes),
    ("bound", Group::Fixes),
    ("survive", Group::Fixes),
    ("handle", Group::Fixes),
    ("correct", Group::Fixes),
    ("restore", Group::Fixes),
    ("prevent", Group::Fixes),
    ("repair", Group::Fixes),
    ("flush", Group::Fixes),
    ("spell", Group::Fixes),
    ("add", Group::New),
    ("adds", Group::New),
    ("new", Group::New),
    ("feat", Group::New),
    ("support", Group::New),
    ("show", Group::New),
    ("let", Group::New),
    ("allow", Group::New),
    ("introduce", Group::New),
    ("enable", Group::New),
    ("offer", Group::New),
    ("perf", Group::Faster),
    ("speed", Group::Faster),
    ("faster", Group::Faster),
    ("cache", Group::Faster),
    ("cut", Group::Faster),
    ("warm", Group::Faster),
    ("trim", Group::Faster),
    ("reuse", Group::Faster),
    ("docs", Group::Skip),
    ("doc", Group::Skip),
    ("ci", Group::Skip),
    ("test", Group::Skip),
    ("tests", Group::Skip),
    ("chore", Group::Skip),
    ("refactor", Group::Skip),
    ("style", Group::Skip),
    ("split", Group::Skip),
    ("move", Group::Skip),
    ("rename", Group::Skip),
    ("share", Group::Skip),
    ("unify", Group::Skip),
    ("point", Group::Skip),
    ("merge", Group::Skip),
    ("bump", Group::Skip),
    ("release", Group::Skip),
];

/// The group of one commit subject: a known `scope:` prefix decides (`docs:`, `fix:`), an unknown one
/// (`Debugger:`) is dropped and the rest read; then the first word; then a stated speed-up anywhere.
pub(super) fn classify(subject: &str) -> Group {
    let mut s = subject.trim();
    if let Some((scope, rest)) = s.split_once(':').filter(|(p, _)| !p.contains(' ') && !p.is_empty()) {
        let scope = scope.split('(').next().unwrap_or(scope).to_ascii_lowercase();
        if let Some(&(_, g)) = WORDS.iter().find(|(w, _)| *w == scope) {
            return g;
        }
        s = rest.trim();
    }
    let first = s.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_ascii_lowercase();
    let lower = s.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    if words.iter().any(|w| matches!(*w, "test" | "tests")) {
        return Group::Skip;
    }
    if let Some(&(_, g)) = WORDS.iter().find(|(w, _)| *w == first) {
        return g;
    }
    // a number of ms alone can be a bound or a wait, not a speed-up: only the words say it
    if ["faster", "sooner", "quicker"].iter().any(|w| lower.contains(w)) {
        return Group::Faster;
    }
    Group::Other
}

/// Lines per group and in all (the header included).
const PER_GROUP: usize = 5;
const MAX_LINES: usize = 15;
/// A subject longer than this is cut at a word with `…`.
const WIDTH: usize = 90;

fn cut(s: &str) -> String {
    if s.chars().count() <= WIDTH {
        return s.to_string();
    }
    let head: String = s.chars().take(WIDTH).collect();
    let head = head.rsplit_once(' ').map_or(head.as_str(), |(h, _)| h).trim_end_matches([',', ';', ' ']);
    format!("{head}…")
}

/// The summary: `header` (when given), up to [`PER_GROUP`] subjects per non-empty group within [`MAX_LINES`],
/// then `…and M more: <url>` for everything not listed (`total` commits in all, the list may be shorter), or just
/// the address when all were listed.
pub(super) fn render(header: Option<&str>, subjects: &[String], total: usize, url: &str, fancy: bool) -> String {
    let (b, d, r) = if fancy { ("\x1b[1m", DIM, RESET) } else { ("", "", "") };
    let mut out: Vec<String> = header.map(|h| format!("{b}{h}{r}")).into_iter().collect();
    let budget = MAX_LINES - 1; // the closing line
    let mut shown = 0;
    for (group, name) in SHOWN {
        let items: Vec<&String> = subjects.iter().filter(|s| classify(s) == group).collect();
        if items.is_empty() || out.len() + 2 > budget {
            continue;
        }
        out.push(format!("{b}{name} ({}){r}", items.len()));
        for s in items.iter().take(PER_GROUP.min(budget - out.len())) {
            out.push(format!(" - {}", cut(s)));
            shown += 1;
        }
    }
    let more = total.max(subjects.len()) - shown;
    out.push(if more > 0 { format!("{d}…and {more} more: {url}{r}") } else { format!("{d}{url}{r}") });
    out.join("\n")
}

/// The first line of each commit message in a GitHub commit list.
fn subjects(list: &serde_json::Value) -> Vec<String> {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    let first =
        |c: &serde_json::Value| c["commit"]["message"].as_str().map(|m| m.lines().next().unwrap_or("").to_string());
    list.iter().filter_map(first).collect()
}

/// A GitHub API answer as JSON within [`LOOKUP`], or `None` on any failure.
async fn get_json(url: &str) -> Option<serde_json::Value> {
    let c = client(LOOKUP.as_secs())?;
    let ask = c.get(url).header("Accept", "application/vnd.github+json").send();
    let r = tokio::time::timeout(LOOKUP, ask).await.ok()?.ok()?;
    if !r.status().is_success() {
        return None;
    }
    tokio::time::timeout(LOOKUP, r.json()).await.ok()?.ok()
}

async fn get_json_owned(url: String) -> Option<serde_json::Value> {
    get_json(&url).await
}

/// How long a changelog lookup may take: an update is never held up by it.
pub(super) const LOOKUP: Duration = Duration::from_secs(2);

/// The commits from `old` to `new` (subjects, newest first, and the total), or `None` when GitHub did not answer.
pub(super) async fn compare(src: &Sources, old: &str, new: &str) -> Option<(Vec<String>, usize)> {
    let v = get_json(&format!("{}/compare/{old}...{new}", src.api)).await?;
    let mut s = subjects(&v["commits"]);
    s.reverse();
    let total = v["total_commits"].as_u64().map_or(s.len(), |n| n as usize);
    Some((s, total))
}

/// The summary of an update from `old` to `new`: the groups, or just the address when GitHub did not answer.
pub(super) async fn summary(src: &Sources, old: &str, new: &str, header: Option<&str>, fancy: bool) -> String {
    let url = format!("{}/compare/{old}...{new}", src.web);
    match compare(src, old, new).await {
        Some((s, total)) => render(header, &s, total, &url, fancy),
        None => render(header, &[], 0, &url, fancy),
    }
}

/// Where the last update is remembered (`<old> <new>`), for `nexo changelog`.
fn last_file() -> PathBuf {
    nexo_core::paths::data_dir().join("last-update")
}

pub(super) fn remember(old: &str, new: &str) {
    if plain_tag(old) && plain_tag(new) {
        let _ = std::fs::write(last_file(), format!("{old} {new}\n"));
    }
}

fn last() -> Option<(String, String)> {
    let t = std::fs::read_to_string(last_file()).ok()?;
    let (a, b) = t.trim().split_once(' ')?;
    (plain_tag(a) && plain_tag(b)).then(|| (a.to_string(), b.to_string()))
}

/// `nexo changelog`: the last installed update, or with `n` the newest `n` commits up to this build.
pub async fn changelog(n: Option<usize>) -> anyhow::Result<i32> {
    let (src, fancy) = (Sources::live(), Ui::detect_fancy());
    let n = match (n, last()) {
        (None, Some((old, new))) => {
            let tag = |t: &str| short(t.trim_start_matches("build-")).to_string();
            let head = format!("nexo {} → {}", tag(&old), tag(&new));
            println!("{}", summary(&src, &old, &new, Some(&head), fancy).await);
            return Ok(0);
        }
        (n, _) => n.unwrap_or(10).clamp(1, 100),
    };
    let mut at = if commit() == "unknown" { "main" } else { commit() };
    let ask = |at: &str| get_json_owned(format!("{}/commits?sha={at}&per_page={n}", src.api));
    let mut list = ask(at).await;
    if list.is_none() && at != "main" {
        // a build of a commit GitHub does not have (a local one): the published history instead
        at = "main";
        list = ask(at).await;
    }
    let url = format!("{}/commits/{at}", src.web);
    let head = format!("nexo {} ({}): last {n} commits", env!("CARGO_PKG_VERSION"), short(at));
    let s = list.as_ref().map(subjects).unwrap_or_default();
    println!("{}", render(Some(&head), &s, s.len(), &url, fancy));
    Ok(0)
}

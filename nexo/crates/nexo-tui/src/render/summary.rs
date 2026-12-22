//! The line that closes a finished turn: elapsed, steps, tokens in and out, cache hit, cost
//! and the tool calls by kind. Every number has a fixed width so the lines of successive turns
//! line up; narrow windows drop the least useful pieces first (calls, cache, steps).

use nexo_core::stream::Usage;
use nexo_core::tool::catalog::{role, Role};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::blocks::{fmt_k, fmt_ms};
use super::wrap::width;
use crate::theme::Theme;

/// Programs whose first argument is the script that does the work.
pub(crate) const INTERPRETERS: [&str; 7] = ["python", "python3", "node", "ruby", "bash", "sh", "zsh"];

/// A short shell label when a call has no description. Name a script rather than its interpreter.
pub(crate) fn shell_name(line: &str) -> String {
    let cmd = line.rsplit("&&").next().unwrap_or(line);
    let mut words = cmd.split_whitespace();
    let prog = words.next().unwrap_or("").rsplit('/').next().unwrap_or("");
    let Some(arg) = words.next().filter(|w| !w.starts_with('-')) else { return prog.to_string() };
    if INTERPRETERS.contains(&prog) {
        let file = arg.trim_matches(['\'', '"']).rsplit('/').next().unwrap_or("");
        if !file.is_empty() {
            return file.to_string();
        }
    }
    if arg.starts_with('/') {
        prog.to_string()
    } else {
        format!("{prog} {arg}")
    }
}

/// What a turn did, counted as its events arrive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnTally {
    /// Model calls made.
    pub steps: u32,
    /// Tool calls by kind word, in the order first seen.
    pub calls: Vec<(&'static str, u32)>,
}

impl TurnTally {
    pub fn count_call(&mut self, tool: &str) {
        let k = kind_word(tool);
        match self.calls.iter_mut().find(|(w, _)| *w == k) {
            Some((_, n)) => *n += 1,
            None => self.calls.push((k, 1)),
        }
    }
}

/// What a tool call does, for the sentence of a group of calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    File,
    Page,
    Edit,
    Shell,
    Pattern,
    Dir,
    Web,
    Agent,
    Other,
}

/// How a tool is counted: its kind word and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Class {
    pub kind: &'static str,
    pub what: What,
}

/// The one classification of tools: `kind_word` and the group lines both read it.
pub fn classify(tool: &str) -> Class {
    let (kind, what) = match role(tool) {
        Role::ReadFile => ("read", What::File),
        Role::ReadPage => ("read", What::Page),
        Role::Edit => ("edit", What::Edit),
        Role::Shell => ("run", What::Shell),
        Role::FindPattern => ("find", What::Pattern),
        Role::FindDir => ("find", What::Dir),
        Role::FindWeb => ("find", What::Web),
        Role::Agent => ("agent", What::Agent),
        // The call counts never had a word for the model's own notes, so they stay "other".
        Role::Note | Role::Other => ("other", What::Other),
    };
    Class { kind, what }
}

/// How an end mark is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkRole {
    Accent,
    Dim,
    Success,
}

/// One kind of tool call: what it is called in a folded card, its icon and how it ends.
pub struct Kind {
    pub id: &'static str,
    /// The icon a folded, finished card leads with, one per `[ui] icons` mode.
    pub icon: Icons,
    /// The glyph a finished, successful call ends with.
    pub mark: &'static str,
    pub role: MarkRole,
    matches: fn(&str) -> bool,
    head: fn(&str, &serde_json::Value) -> Option<String>,
}

/// One icon per drawing mode. Every one is a single cell wide: no emoji, no wide glyph.
pub struct Icons {
    pub unicode: &'static str,
    /// A Nerd Font glyph (private use area), drawn only when `[ui] icons = "nerd"`.
    pub nerd: &'static str,
    pub ascii: &'static str,
}

/// The icon of a kind in a resolved mode (`auto` reads as unicode here: resolve it first).
pub fn icon(kind: &Kind, mode: nexo_core::config::IconMode) -> &'static str {
    use nexo_core::config::IconMode as M;
    match mode {
        M::Nerd => kind.icon.nerd,
        M::Ascii => kind.icon.ascii,
        M::Unicode | M::Auto => kind.icon.unicode,
    }
}

fn arg<'a>(a: &'a serde_json::Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(|v| v.as_str()).map(|s| s.lines().next().unwrap_or("").trim()).filter(|s| !s.is_empty())
}

fn with(prefix: &str, v: Option<&str>) -> Option<String> {
    v.map(|v| format!("{prefix}{v}"))
}

fn plan_head(_: &str, a: &serde_json::Value) -> Option<String> {
    let items = a.get("items")?.as_array()?;
    let done = items.iter().filter(|i| i.get("status").and_then(|s| s.as_str()) == Some("done")).count();
    Some(format!("Plan {done}/{}", items.len()))
}

fn mcp_parts(tool: &str) -> Option<(&str, &str)> {
    tool.strip_prefix("mcp__").and_then(|r| r.split_once("__")).filter(|(s, t)| !s.is_empty() && !t.is_empty())
}

/// The one table of tool kinds. The first row that matches wins.
pub const KINDS: &[Kind] = &[
    Kind {
        id: "ask_user",
        icon: Icons { unicode: "↳", nerd: "\u{f128}", ascii: "?" },
        mark: "↳",
        role: MarkRole::Accent,
        matches: |t| t == "ask_user",
        head: |_, a| with("Asked you: ", arg(a, "question")),
    },
    Kind {
        id: "todo",
        icon: Icons { unicode: "≣", nerd: "\u{f0ae}", ascii: "=" },
        mark: "≣",
        role: MarkRole::Accent,
        matches: |t| t == "todo",
        head: |t, a| plan_head(t, a).or(Some("Plan".into())),
    },
    // a finished sub-agent keeps its `✓` on the folded row (see `folded_lead`): its icons are kept so
    // that every kind has one in each mode, and are not drawn there today
    Kind {
        id: "task",
        icon: Icons { unicode: "⇉", nerd: "\u{f0c0}", ascii: "&" },
        mark: "⇉",
        role: MarkRole::Accent,
        matches: |t| t == "task",
        head: |_, a| with("Sub-agent: ", arg(a, "description")),
    },
    Kind {
        id: "jobs",
        icon: Icons { unicode: "●", nerd: "\u{f085}", ascii: "%" },
        mark: "●",
        role: MarkRole::Dim,
        matches: |t| t == "jobs",
        head: |_, a| {
            let act = arg(a, "action").unwrap_or("list");
            match a.get("id").and_then(|v| v.as_i64()) {
                Some(id) => Some(format!("Job {id} · {act}")),
                None => Some(format!("Jobs · {act}")),
            }
        },
    },
    Kind {
        id: "skill",
        icon: Icons { unicode: "✦", nerd: "\u{f0d0}", ascii: "*" },
        mark: "✦",
        role: MarkRole::Accent,
        matches: |t| t == "skill",
        head: |_, a| with("Skill: ", arg(a, "name")),
    },
    Kind {
        id: "web_search",
        icon: Icons { unicode: "⌕", nerd: "\u{f0ac}", ascii: "@" },
        mark: "⌕",
        role: MarkRole::Dim,
        matches: |t| t == "web_search",
        head: |_, a| arg(a, "query").map(str::to_string),
    },
    Kind {
        id: "web_fetch",
        icon: Icons { unicode: "◎", nerd: "\u{f0ed}", ascii: "<" },
        mark: "◎",
        role: MarkRole::Dim,
        matches: |t| t == "web_fetch",
        head: |_, a| arg(a, "url").map(|u| u.split_once("://").map_or(u, |(_, r)| r).trim_end_matches('/').to_string()),
    },
    Kind {
        id: "edit",
        icon: Icons { unicode: "✎", nerd: "\u{f040}", ascii: "+" },
        mark: "✎",
        role: MarkRole::Accent,
        matches: |t| t == "edit" || t == "write",
        head: |_, a| arg(a, "path").map(str::to_string),
    },
    Kind {
        id: "read",
        icon: Icons { unicode: "◉", nerd: "\u{f06e}", ascii: "o" },
        mark: "◉",
        role: MarkRole::Dim,
        matches: |t| t == "read",
        head: |_, a| arg(a, "path").map(str::to_string),
    },
    Kind {
        id: "find",
        icon: Icons { unicode: "⊙", nerd: "\u{f002}", ascii: "/" },
        mark: "⌕",
        role: MarkRole::Dim,
        matches: |t| t == "grep" || t == "glob",
        head: |_, a| arg(a, "pattern").map(str::to_string),
    },
    Kind {
        id: "bash",
        icon: Icons { unicode: "▸", nerd: "\u{f489}", ascii: ">" },
        mark: "▸",
        role: MarkRole::Dim,
        matches: |t| t == "bash",
        head: |_, a| arg(a, "command").map(str::to_string),
    },
    Kind {
        id: "mcp",
        icon: Icons { unicode: "◈", nerd: "\u{f1e6}", ascii: "#" },
        mark: "◈",
        role: MarkRole::Dim,
        matches: |t| mcp_parts(t).is_some(),
        head: |t, _| mcp_parts(t).map(|(s, n)| format!("{s}: {n}")),
    },
    Kind {
        id: "goal",
        icon: Icons { unicode: "⚑", nerd: "\u{f024}", ascii: "!" },
        mark: "⚑",
        role: MarkRole::Accent,
        matches: |t| t == "goal" || t == "goal_brief",
        head: |t, a| {
            if t == "goal" {
                // the tool is named once by the card, so the head is the action and a short part of its text
                let text = arg(a, "text");
                return match (arg(a, "action"), text) {
                    (Some(act), Some(x)) => Some(format!("{act} · {x}")),
                    (Some(x), None) => Some(x.to_string()),
                    (None, Some(x)) => Some(x.to_string()),
                    (None, None) => None,
                };
            }
            Some(match arg(a, "goal").or_else(|| arg(a, "brief")) {
                Some(g) => format!("Goal: {g}"),
                None => "Goal".into(),
            })
        },
    },
];

/// The row of `KINDS` for a tool, if it has one.
pub fn kind_of(tool: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| (k.matches)(tool))
}

/// The folded headline of a call, if its kind has one.
pub fn headline(tool: &str, args: &serde_json::Value) -> Option<String> {
    let k = kind_of(tool)?;
    (k.head)(tool, args)
}

/// Whether a command's output reads as a passing test run.
pub fn tests_passed(output: &str) -> bool {
    let o = output.to_lowercase();
    (o.contains("test result: ok") || o.contains(" passed") || o.contains("tests pass")) && !o.contains("failed")
}

/// The glyph and style a call ends with. Failure is always `✗` in the error colour; a tool
/// with no row keeps the green `✓`. `ok_tests` is true when a shell run's output shows passing tests.
pub fn end_mark(
    tool: &str,
    status: crate::render::blocks::ToolStatus,
    theme: &Theme,
    ok_tests: bool,
) -> (&'static str, Style) {
    use crate::render::blocks::ToolStatus as S;
    let plain = |c| if theme.mono { Style::default() } else { theme.style(c) };
    match status {
        S::Failed => ("✗", plain(theme.error)),
        S::Denied => ("⊘", plain(theme.warn)),
        S::Skipped => ("–", if theme.mono { Style::default() } else { theme.dim() }),
        S::Running | S::Pending => ("…", plain(theme.accent)),
        S::Done => match kind_of(tool) {
            None => ("✓", plain(theme.success)),
            Some(k) if k.id == "task" || (k.id == "bash" && ok_tests) => ("✓", plain(theme.success)),
            Some(k) => (
                k.mark,
                match k.role {
                    MarkRole::Accent => plain(theme.accent),
                    MarkRole::Success => plain(theme.success),
                    MarkRole::Dim if theme.mono => Style::default(),
                    MarkRole::Dim => theme.dim(),
                },
            ),
        },
    }
}

/// The lead of a finished, folded call in an icon mode (`auto` taken as `unicode`): its kind's icon
/// in place of the end mark, and its text. In nerd mode a shell command (`is_command`, not a
/// description) also gives its program to a glyph: leading, the glyph is the icon and the program
/// word goes (`python3 tool.py` -> `[Python] tool.py`); after a prefix, the shell icon leads and the
/// glyph stands where the program was (`sudo cargo build` -> `[shell] sudo [Cargo] build`). A tool with
/// no row, a sub-agent and a run whose tests passed (`✓`) keep their mark: `None`. Only the folded
/// line uses this; the call keeps its text.
pub fn folded_lead(
    tool: &str,
    mark: &'static str,
    text: &str,
    is_command: bool,
    mode: nexo_core::config::IconMode,
) -> Option<(&'static str, String)> {
    let k = kind_of(tool).filter(|k| k.id != "task" && mark != "✓")?;
    let mode = crate::icons::resolve_from(mode, false);
    if mode == nexo_core::config::IconMode::Nerd && k.id == "bash" && is_command {
        if let Some((lead, rest)) = crate::icons::nerd_command(text) {
            return Some(if lead.is_empty() { (icon(k, mode), rest) } else { (lead, rest) });
        }
    }
    Some((icon(k, mode), text.to_string()))
}

/// What a copy of a folded head drawn with [`folded_lead`] takes instead of the screen: the whole row,
/// or its icon and text, give `original` uncut; the program glyph alone gives the program word as it
/// was written (`python3`), and a kind's icon alone gives nothing. The head is `[icon + " ", text, ..]`;
/// `is_command` as given to [`folded_lead`].
pub fn lead_swaps(head: &Line<'_>, original: &str, is_command: bool) -> Vec<crate::regions::Swap> {
    use crate::regions::Swap;
    let (Some(icon), Some(text)) = (head.spans.first(), head.spans.get(1)) else { return Vec::new() };
    let swap =
        |col: usize, cols: usize, text: &str| Swap { line: 0, col: col as u16, cols: cols as u16, text: text.into() };
    let row: usize = head.spans.iter().map(|s| width(&s.content)).sum();
    let lead = width(&icon.content);
    let mut out = vec![swap(0, row, original), swap(0, lead + width(&text.content), original)];
    // only a Nerd glyph (private use area) can stand for a program: no lookup for any other head
    let private = |s: &str| s.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c));
    let program = (is_command && (private(&icon.content) || private(&text.content)))
        .then(|| crate::icons::program_word(original))
        .flatten()
        .and_then(|(s, e, word)| crate::icons::program_of(&word).map(|p| (p.nerd, &original[s..e])));
    let glyph = icon.content.trim_end();
    // the icon with its space, then the icon alone
    let icon_says = |out: &mut Vec<Swap>, says: &str| {
        out.push(swap(0, lead, says));
        out.push(swap(0, width(glyph), says));
    };
    match program {
        Some((nerd, word)) if glyph == nerd => icon_says(&mut out, word),
        Some((nerd, word)) => {
            icon_says(&mut out, "");
            if let Some(at) = text.content.find(nerd) {
                out.push(swap(lead + width(&text.content[..at]), width(nerd), word));
            }
        }
        None => icon_says(&mut out, ""),
    }
    out
}

/// The short word a tool is counted under.
pub fn kind_word(tool: &str) -> &'static str {
    classify(tool).kind
}

/// `3 read 2 edit 1 run`.
pub fn calls_text(calls: &[(&'static str, u32)]) -> String {
    calls.iter().map(|(k, n)| format!("{n} {k}")).collect::<Vec<_>>().join(" ")
}

/// Share of the input the cache served, in percent (None without input).
pub fn cache_pct(u: &Usage) -> Option<u64> {
    let t = u.total_input();
    (t > 0).then(|| ((u.cache_read as f64 / t as f64) * 100.0).round() as u64)
}

/// The pieces of the line as `(text, style)`, in display order, widest form.
fn pieces(theme: &Theme, u: &Usage, cost: f64, ms: u64, t: &TurnTally, plan: bool) -> Vec<(String, Style)> {
    let dim = theme.dim();
    let mut out = vec![(format!("{:>6}", fmt_ms(ms)), dim)];
    out.push((format!("{:>2} {}", t.steps.min(99), if t.steps == 1 { "step " } else { "steps" }), dim));
    out.push((format!("↑{:>5}", fmt_k(u.total_input())), theme.style(theme.info)));
    out.push((format!("↓{:>5}", fmt_k(u.output)), theme.style(theme.fg)));
    let (txt, col) = match cache_pct(u) {
        Some(p) => {
            let c = if p >= 50 {
                theme.success
            } else if p >= 20 {
                theme.warn
            } else {
                theme.dim
            };
            (format!("hit{:>3}%", p.min(100)), c)
        }
        None => ("      ".to_string(), theme.dim),
    };
    out.push((txt, theme.style(col)));
    if plan {
        // a subscription: what the API would have charged, not money spent
        let txt = if cost > 0.0 { crate::app::plan_value(cost) } else { " ".repeat(7) };
        out.push((txt, dim));
    } else {
        let cost_txt = if cost > 0.0 { format!("${:<6.4}", cost.min(99.0)) } else { " ".repeat(7) };
        out.push((cost_txt, theme.style(theme.money)));
    }
    if !t.calls.is_empty() {
        out.push((calls_text(&t.calls), theme.style(theme.accent2)));
    }
    out
}

/// Indices into `pieces` that stay at each tier, from everything to the bare minimum.
const TIERS: [&[usize]; 4] = [&[0, 1, 2, 3, 4, 5, 6], &[0, 1, 2, 3, 4, 5], &[0, 2, 3, 5], &[0, 2, 3]];

/// The summary line for a width of `w` cells.
pub fn summary_line(theme: &Theme, u: &Usage, cost: f64, ms: u64, t: &TurnTally, w: usize) -> Line<'static> {
    summary_line_for(theme, u, cost, ms, t, w, false)
}

/// The same line; on a plan the cost reads as API value.
pub fn summary_line_for(
    theme: &Theme,
    u: &Usage,
    cost: f64,
    ms: u64,
    t: &TurnTally,
    w: usize,
    plan: bool,
) -> Line<'static> {
    let all = pieces(theme, u, cost, ms, t, plan);
    let gap = 2;
    let mut chosen: Vec<usize> = Vec::new();
    for tier in TIERS {
        let idx: Vec<usize> = tier.iter().copied().filter(|i| *i < all.len()).collect();
        let need = 2 + idx.iter().map(|i| width(&all[*i].0)).sum::<usize>() + gap * idx.len().saturating_sub(1);
        chosen = idx;
        if need <= w {
            break;
        }
    }
    let mut spans = vec![Span::raw("  ")];
    for (n, i) in chosen.iter().enumerate() {
        if n > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(all[*i].0.clone(), all[*i].1));
    }
    Line::from(spans)
}

/// The quiet line of a finished turn, all in the dim colour: `14.4s · $0.0042`, never more than one row of
/// `w` cells. On a plan the cost reads as API value (`≈$0.0042 API value`). What does not
/// fit goes in this order: the words after the plan's figure, the cost (the time alone), then the cut with `…`.
pub fn short_line(theme: &Theme, cost: f64, ms: u64, plan: bool, w: usize) -> Line<'static> {
    let time = format!("  {}", fmt_ms(ms));
    let mut forms = Vec::new();
    if cost > 0.0 {
        if plan {
            let said = crate::app::plan_value(cost);
            forms.push(format!("{time} · {said}"));
            forms.push(format!("{time} · {}", said.split_once(' ').map_or(said.as_str(), |(figure, _)| figure)));
        } else {
            forms.push(format!("{time} · ${:.4}", cost.min(99.0)));
        }
    }
    forms.push(time);
    let last = forms.len() - 1;
    let text = match forms.iter().position(|f| super::wrap::width(f) <= w) {
        Some(i) => forms.swap_remove(i),
        None => super::wrap::truncate(&forms[last], w),
    };
    Line::from(Span::styled(text, theme.dim()))
}

/// The line as plain text (tests, captures).
pub fn plain(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage() -> Usage {
        Usage {
            input: 2000,
            output: 1200,
            cache_read: 10_000,
            cache_write: 0,
            cache_write_1h: 0,
            transformations: 0,
            reasoning: 0,
        }
    }

    fn tally() -> TurnTally {
        let mut t = TurnTally { steps: 4, ..Default::default() };
        for n in ["read", "read", "read", "edit", "edit", "bash"] {
            t.count_call(n);
        }
        t
    }

    #[test]
    fn calls_are_counted_by_kind() {
        assert_eq!(calls_text(&tally().calls), "3 read 2 edit 1 run");
    }

    #[test]
    fn kind_word_is_unchanged_after_classify_refactor() {
        let kinds: Vec<&str> =
            ["read", "web_fetch", "write", "edit", "bash", "grep", "glob", "ls", "web_search", "task", "todo"]
                .iter()
                .map(|t| kind_word(t))
                .collect();
        assert_eq!(kinds, ["read", "read", "edit", "edit", "run", "find", "find", "find", "find", "agent", "other"]);
        assert_eq!(classify("web_fetch").what, What::Page);
        assert_eq!(classify("mcp__slack__post").what, What::Other);
    }

    #[test]
    fn cache_share_rounds() {
        assert_eq!(cache_pct(&usage()), Some(83));
        assert_eq!(cache_pct(&Usage::default()), None);
    }

    #[test]
    fn wide_line_has_everything() {
        let l = summary_line(&Theme::dark(), &usage(), 0.0123, 12_300, &tally(), 120);
        let s = plain(&l);
        assert!(s.contains("12.3s"), "{s}");
        assert!(s.contains(" 4 steps"), "{s}");
        assert!(s.contains("↑12.0k"), "{s}");
        assert!(s.contains("↓ 1.2k"), "{s}");
        assert!(s.contains("hit 83%"), "{s}");
        assert!(s.contains("$0.0123"), "{s}");
        assert!(s.ends_with("3 read 2 edit 1 run"), "{s}");
    }

    #[test]
    fn narrow_line_collapses_and_fits() {
        for w in [40usize, 50, 60, 80] {
            let s = plain(&summary_line(&Theme::dark(), &usage(), 0.0123, 12_300, &tally(), w));
            assert!(width(&s) <= w, "{w}: {s:?}");
            assert!(s.contains("↑"), "{w}: {s}");
        }
        let s = plain(&summary_line(&Theme::dark(), &usage(), 0.0123, 12_300, &tally(), 40));
        assert!(!s.contains("read"), "{s}");
    }

    #[test]
    fn width_does_not_jump_between_turns() {
        let a = plain(&summary_line(&Theme::dark(), &usage(), 0.0123, 900, &TurnTally::default(), 120));
        let u2 = Usage { input: 150_000, output: 90, cache_read: 0, ..Default::default() };
        let b = plain(&summary_line(&Theme::dark(), &u2, 1.5, 125_000, &TurnTally::default(), 120));
        assert_eq!(width(&a), width(&b), "{a:?} vs {b:?}");
    }

    #[test]
    fn every_kind_has_headline_and_mark() {
        use crate::render::blocks::ToolStatus as S;
        use serde_json::json;
        let cases = [
            ("ask_user", json!({"question":"Tabs?"}), "Asked you: Tabs?", "↳"),
            ("todo", json!({"items":[{"text":"a","status":"done"},{"text":"b"}]}), "Plan 1/2", "≣"),
            ("task", json!({"description":"map it"}), "Sub-agent: map it", "✓"),
            ("jobs", json!({"action":"output","id":3}), "Job 3 · output", "●"),
            ("skill", json!({"name":"pdf"}), "Skill: pdf", "✦"),
            ("web_search", json!({"query":"rust"}), "rust", "⌕"),
            ("web_fetch", json!({"url":"https://a.b/c/"}), "a.b/c", "◎"),
            ("edit", json!({"path":"a.rs"}), "a.rs", "✎"),
            ("write", json!({"path":"b.rs"}), "b.rs", "✎"),
            ("read", json!({"path":"a.rs"}), "a.rs", "◉"),
            ("grep", json!({"pattern":"fn x"}), "fn x", "⌕"),
            ("glob", json!({"pattern":"*.rs"}), "*.rs", "⌕"),
            ("bash", json!({"command":"ls\nx"}), "ls", "▸"),
            ("mcp__slack__post", json!({}), "slack: post", "◈"),
            ("goal_brief", json!({}), "Goal", "⚑"),
            ("goal", json!({"action":"done"}), "done", "⚑"),
            (
                "goal",
                json!({"action":"set","text":"Seguir con esto sin parar ni preguntar (vuelvo en una horita)"}),
                "set · Seguir con esto sin parar ni preguntar (vuelvo en una horita)",
                "⚑",
            ),
            ("goal", json!({"action":"wait","text":"choose"}), "wait · choose", "⚑"),
        ];
        for theme in [Theme::dark(), Theme::mono()] {
            for (tool, args, head, mark) in &cases {
                assert_eq!(headline(tool, args).as_deref(), Some(*head), "{tool}");
                let (m, st) = end_mark(tool, S::Done, &theme, false);
                assert_eq!(m, *mark, "{tool}");
                assert_eq!(width(m), 1, "{tool}");
                assert_ne!(m, "✔");
                if theme.mono {
                    assert_eq!(st.fg, None, "{tool}");
                }
                let (f, fs) = end_mark(tool, S::Failed, &theme, true);
                assert_eq!(f, "✗");
                if !theme.mono {
                    assert_eq!(fs.fg, Some(theme.error));
                }
            }
        }
        let d = Theme::dark();
        assert_eq!(end_mark("bash", S::Done, &d, true).0, "✓");
        assert_eq!(end_mark("mystery", S::Done, &d, false), ("✓", d.style(d.success)));
        assert!(headline("mystery", &serde_json::json!({})).is_none());
        assert!(tests_passed("test result: ok. 3 passed") && !tests_passed("1 failed, 2 passed"));
    }

    #[test]
    fn every_icon_is_one_cell_in_every_mode() {
        use nexo_core::config::IconMode as M;
        use unicode_width::UnicodeWidthStr;
        for k in KINDS {
            for mode in [M::Auto, M::Unicode, M::Nerd, M::Ascii] {
                let i = icon(k, mode);
                assert_eq!(UnicodeWidthStr::width(i), 1, "{} {mode:?} {i:?}", k.id);
                assert_eq!(i.chars().count(), 1, "{} {mode:?}", k.id);
                assert_ne!(i, "✔");
            }
            assert!(k.icon.ascii.is_ascii() && !k.icon.ascii.trim().is_empty(), "{}", k.id);
            assert!(('\u{e000}'..='\u{f8ff}').contains(&k.icon.nerd.chars().next().unwrap()), "{}", k.id);
        }
    }

    #[test]
    fn the_web_is_not_a_local_search() {
        use nexo_core::config::IconMode as M;
        let (web, find) = (kind_of("web_search").unwrap(), kind_of("grep").unwrap());
        for mode in [M::Unicode, M::Nerd, M::Ascii] {
            assert_ne!(icon(web, mode), icon(find, mode), "{mode:?}");
        }
    }

    #[test]
    fn the_folded_lead_trades_the_name_for_the_icon() {
        use nexo_core::config::IconMode as M;
        let lead = |tool, mark, text, cmd, mode| folded_lead(tool, mark, text, cmd, mode);
        assert_eq!(lead("web_search", "⌕", "rust", false, M::Unicode), Some(("⌕", "rust".into())));
        assert_eq!(lead("grep", "⌕", "fn x", false, M::Ascii), Some(("/", "fn x".into())));
        assert_eq!(lead("grep", "⌕", "fn x", false, M::Unicode), Some(("⊙", "fn x".into())));
        assert_eq!(lead("bash", "▸", "python3 tool.py", true, M::Unicode), Some(("▸", "python3 tool.py".into())));
        assert_eq!(lead("bash", "▸", "python3 tool.py", true, M::Ascii), Some((">", "python3 tool.py".into())));
        assert_eq!(lead("bash", "▸", "python3 tool.py", true, M::Nerd), Some(("\u{e73c}", "tool.py".into())));
        // a description is not a command: no program glyph
        assert_eq!(lead("bash", "▸", "python3 tool.py", false, M::Nerd), Some(("\u{f489}", "python3 tool.py".into())));
        assert_eq!(
            lead("bash", "▸", "sudo nice -n 19 cargo build", true, M::Nerd),
            Some(("\u{f489}", "sudo nice -n 19 \u{e7a8} build".into()))
        );
        // passing tests, a sub-agent and an unknown tool keep their mark
        assert_eq!(lead("bash", "✓", "cargo test", true, M::Nerd), None);
        assert_eq!(lead("task", "✓", "x", false, M::Unicode), None);
        assert_eq!(lead("mystery", "✓", "x", false, M::Unicode), None);
    }
}

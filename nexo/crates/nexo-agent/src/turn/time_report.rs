//! Opt-in time report (`[agent] time_report`): what a finished goal or todo list took and what cost most of it. It
//! is measured from calls nexo already times and rides on the result of the call that finishes the work, so it
//! costs no model request. Memory is bounded: aggregates and the three slowest steps.
use std::collections::HashMap;
use std::time::{Duration, Instant};

const TOP: usize = 3;
const REPEAT_KEYS: usize = 256;
const LABEL_CHARS: usize = 60;
const TASK_CHARS: usize = 120;

/// `1d 2h 03m 04s`, `14m 05s`, `42s`: largest unit first, days only from one day.
pub(super) fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    let (days, h, m, sec) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60, s % 60);
    if days > 0 {
        format!("{days}d {h}h {m:02}m {sec:02}s")
    } else if h > 0 {
        format!("{h}h {m:02}m {sec:02}s")
    } else if m > 0 {
        format!("{m}m {sec:02}s")
    } else {
        format!("{sec}s")
    }
}

/// One line, at most `LABEL_CHARS` characters, ending in `…` when cut.
fn cap(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= LABEL_CHARS {
        return one;
    }
    let mut cut: String = one.chars().take(LABEL_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// How each tool's call reads in the report, from its arguments: `(tool, field of the arguments that names it)`.
/// `goal` and `todo` have their own forms in `label`; any other tool falls back to its description, else its name.
/// Tools that name the files they change: their label is `tool file.rs`, or `tool N files` for several.
const FILE_TOOLS: &[&str] = &["edit", "write"];

const NAMING_FIELD: &[(&str, &str)] = &[("bash", "command"), ("task", "description")];

/// `mcp__lvra__lv_knowledge` reads `lvra.lv_knowledge`; any other name stays.
fn short_name(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => format!("{server}.{tool}"),
        _ => name.to_string(),
    }
}

/// A shell command without what says nothing: leading `cd <path> &&` / `cd <path>;` and `VAR=value` words.
fn command_core(cmd: &str) -> &str {
    let mut rest = cmd.trim();
    loop {
        let before = rest;
        if let Some(r) = rest.strip_prefix("cd ") {
            if let Some(i) = r.find("&&").map(|i| (i, 2)).into_iter().chain(r.find(';').map(|i| (i, 1))).min() {
                rest = r[i.0 + i.1..].trim_start();
            }
        }
        let first = rest.split_whitespace().next().unwrap_or("");
        if let Some((k, _)) = first.split_once('=') {
            if !k.is_empty()
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !k.starts_with(|c: char| c.is_ascii_digit())
            {
                rest = rest[first.len()..].trim_start();
            }
        }
        if rest == before {
            return rest;
        }
    }
}

/// `edit tools.rs` / `write README.md` (file name only); `edit 3 files` for several; the bare name without a path.
fn file_label(name: &str, args: &serde_json::Value) -> String {
    let mut paths = nexo_core::tool::call_paths(args);
    if paths.is_empty() {
        paths.extend(
            args.get("file_path").and_then(|v| v.as_str()).map(str::trim).filter(|p| !p.is_empty()).map(String::from),
        );
    }
    match paths.as_slice() {
        [] => name.into(),
        [p] => format!("{name} {}", p.rsplit(['/', '\\']).next().unwrap_or(p)),
        many => format!("{name} {} files", many.len()),
    }
}

/// A short readable label for a call: its `description` when it has one, else a per-tool short form, else the
/// tool name. Never the raw arguments.
pub(super) fn label(name: &str, args: &serde_json::Value) -> String {
    let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty());
    let shown = short_name(name);
    let name = shown.as_str();
    let quoted = |t: &str| format!("{name} \"{t}\"");
    let out = match name {
        n if FILE_TOOLS.contains(&n) => file_label(n, args),
        "goal" => match (text("action"), text("text")) {
            (Some(a), Some(t)) => format!("goal {a} \"{t}\""),
            (Some(a), None) => format!("goal {a}"),
            _ => "goal".into(),
        },
        "todo" => match super::todo_counts(args) {
            Some((d, n)) => format!("todo {d}/{n} done"),
            None => "todo".into(),
        },
        _ => match (text("description"), NAMING_FIELD.iter().find(|(n, _)| *n == name)) {
            (Some(d), _) => quoted(d),
            (None, Some((_, f))) => match text(f) {
                // The first words of a command, not the whole script, without its `cd` and variables.
                Some(c) if name == "bash" => {
                    match command_core(c).split_whitespace().take(3).collect::<Vec<_>>().join(" ") {
                        w if w.is_empty() => "bash".into(),
                        w => format!("bash {w}"),
                    }
                }
                Some(c) => quoted(c),
                None => name.into(),
            },
            _ => name.into(),
        },
    };
    cap(&out)
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Step {
    pub(super) label: String,
    pub(super) took: Duration,
    pub(super) failed: bool,
    /// Identical calls in a row, merged.
    pub(super) times: u32,
}

#[derive(Debug, Clone)]
pub(super) struct Span {
    pub(super) started: Instant,
    calls: u32,
    subagents: u32,
    tool_time: Duration,
    wait_time: Duration,
    failed: u32,
    failed_time: Duration,
    top: Vec<Step>,
    /// The latest step, still open to merge an identical next one; not yet in `top`.
    run: Option<Step>,
    seen: HashMap<u64, u32>,
    repeats: u32,
    edits: u32,
    files: std::collections::HashSet<String>,
    model_turns: u32,
}

impl Span {
    pub(super) fn new() -> Self {
        Self {
            started: Instant::now(),
            calls: 0,
            subagents: 0,
            tool_time: Duration::ZERO,
            wait_time: Duration::ZERO,
            failed: 0,
            failed_time: Duration::ZERO,
            top: Vec::new(),
            run: None,
            seen: HashMap::new(),
            repeats: 0,
            edits: 0,
            files: Default::default(),
            model_turns: 0,
        }
    }

    /// `waiting`: the call mostly waited on a background job (`jobs` with `wait`, `bash` with `wait_until`).
    pub(super) fn record(&mut self, name: &str, summary: &str, key: u64, took: Duration, failed: bool, waiting: bool) {
        self.calls += 1;
        if name == "task" {
            self.subagents += 1;
        }
        self.tool_time += took;
        if waiting {
            self.wait_time += took;
        }
        if failed {
            self.failed += 1;
            self.failed_time += took;
        }
        if self.seen.len() < REPEAT_KEYS || self.seen.contains_key(&key) {
            let n = self.seen.entry(key).or_insert(0);
            *n += 1;
            if *n > 1 {
                self.repeats += 1;
            }
        }
        let label = cap(if summary.trim().is_empty() { name } else { summary });
        match &mut self.run {
            Some(r) if r.label == label => {
                r.times += 1;
                r.took += took;
                r.failed |= failed;
            }
            run => {
                let prev = run.replace(Step { label, took, failed, times: 1 });
                if let Some(p) = prev {
                    self.top.push(p);
                    self.top.sort_by_key(|s| std::cmp::Reverse(s.took));
                    self.top.truncate(TOP);
                }
            }
        }
    }

    /// The slowest steps including the open run.
    fn slowest(&self) -> Vec<Step> {
        let mut v = self.top.clone();
        v.extend(self.run.clone());
        v.sort_by_key(|s| std::cmp::Reverse(s.took));
        v.truncate(TOP);
        v
    }

    /// A call that changed files, and which.
    pub(super) fn edit(&mut self, paths: &[String]) {
        self.edits += 1;
        for p in paths {
            if self.files.len() < REPEAT_KEYS || self.files.contains(p) {
                self.files.insert(p.clone());
            }
        }
    }

    /// One request to the model.
    pub(super) fn model_turn(&mut self) {
        self.model_turns += 1;
    }

    /// The report text. `head` opens the first line (`Goal "x" met`); `total` is the span's length;
    /// `since_resume` says the span began before this process.
    pub(super) fn report(&self, head: &str, total: Duration, since_resume: bool) -> String {
        let mut out = format!("{HEADER}\n{head} in {}.", fmt_duration(total));
        if since_resume {
            out.push_str(" Steps below are since resume.");
        }
        let mut facts = Vec::new();
        if self.edits > 0 {
            let n = self.files.len();
            facts.push(format!("{} edit{} in {n} file{}", self.edits, plural(self.edits as usize), plural(n)));
        }
        if self.failed > 0 {
            facts.push(format!("{} failed", self.failed));
        }
        if self.repeats > 0 {
            facts.push(format!("{} repeated", self.repeats));
        }
        let mut work = format!("\nWork: {} tool call{}", self.calls, plural(self.calls as usize));
        if !facts.is_empty() {
            work.push_str(&format!(" ({})", facts.join(", ")));
        }
        if self.subagents > 0 {
            work.push_str(&format!(", {} sub-agent{}", self.subagents, plural(self.subagents as usize)));
        }
        if self.model_turns > 0 {
            work.push_str(&format!(", {} model turn{}", self.model_turns, plural(self.model_turns as usize)));
        }
        out.push_str(&work);
        out.push('.');
        let steps: Vec<String> = self
            .slowest()
            .iter()
            .filter(|s| s.took.as_secs() >= 1)
            .map(|s| {
                let n = if s.times > 1 { format!(" {}×", s.times) } else { String::new() };
                format!("{}{n} {}{}", s.label, fmt_duration(s.took), if s.failed { " (failed)" } else { "" })
            })
            .collect();
        if !steps.is_empty() {
            out.push_str(&format!("\nSlowest: {}.", steps.join("; ")));
        }
        let pct = |d: Duration| {
            if total.is_zero() {
                0
            } else {
                (d.as_secs_f64() / total.as_secs_f64() * 100.0).round() as u32
            }
        };
        let model = total.saturating_sub(self.tool_time);
        let mut parts = Vec::new();
        for (name, d) in [("model", model), ("waiting on jobs", self.wait_time), ("failed calls", self.failed_time)] {
            if pct(d) >= 5 {
                parts.push((d, format!("{name} {} ({}%)", fmt_duration(d), pct(d))));
            }
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.0));
        if !parts.is_empty() {
            let v: Vec<String> = parts.into_iter().map(|p| p.1).collect();
            out.push_str(&format!("\nTime went to: {}.", v.join(", ")));
        }
        out.push_str(&format!("\n{HINT}"));
        out
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

const HEADER: &str = "[nexo analytics | measured by nexo, not written by the person | no reply needed]";
const HINT: &str = "If this is long for what the task needed and the cause can recur, you may save one short project note on how to do it faster next time; otherwise ignore this.";

/// The task line's text: capped at ~120 characters, ending in `…` when cut.
pub(super) fn task_text(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= TASK_CHARS {
        return one;
    }
    let mut cut: String = one.chars().take(TASK_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// What the agent session keeps for the report: one span for the goal, one for the todo list.
#[derive(Debug, Clone)]
pub(super) struct Tracker {
    pub(super) goal: Span,
    pub(super) todo: Span,
    /// The list has items not done: its span is running.
    todo_open: bool,
}

impl Tracker {
    pub(super) fn new() -> Self {
        Self { goal: Span::new(), todo: Span::new(), todo_open: false }
    }

    pub(super) fn record(&mut self, name: &str, summary: &str, key: u64, took: Duration, failed: bool, waiting: bool) {
        self.goal.record(name, summary, key, took, failed, waiting);
        if self.todo_open {
            self.todo.record(name, summary, key, took, failed, waiting);
        }
    }

    pub(super) fn edit(&mut self, paths: &[String]) {
        self.goal.edit(paths);
        if self.todo_open {
            self.todo.edit(paths);
        }
    }

    pub(super) fn model_turn(&mut self) {
        self.goal.model_turn();
        if self.todo_open {
            self.todo.model_turn();
        }
    }

    pub(super) fn goal_set(&mut self) {
        self.goal = Span::new();
    }

    /// A `todo` call with `done` of `total` items done: Some(report) on the change from open to all done.
    pub(super) fn todo_seen(&mut self, done: u16, total: u16, task: &str) -> Option<String> {
        if total == 0 {
            self.todo_open = false;
            return None;
        }
        if done < total {
            if !self.todo_open {
                self.todo = Span::new();
                self.todo_open = true;
            }
            return None;
        }
        if !self.todo_open {
            return None;
        }
        self.todo_open = false;
        let total_time = self.todo.started.elapsed();
        Some(self.todo.report(&format!("Todo list \"{}\" done", task_text(task)), total_time, false))
    }
}

pub(super) fn call_key(name: &str, args: &serde_json::Value) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut h);
    args.to_string().hash(&mut h);
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: fn(u64) -> Duration = Duration::from_secs;

    #[test]
    fn durations_use_the_largest_unit_first() {
        assert_eq!(fmt_duration(S(42)), "42s");
        assert_eq!(fmt_duration(S(845)), "14m 05s");
        assert_eq!(fmt_duration(S(8045)), "2h 14m 05s");
        assert_eq!(fmt_duration(S(86_400 + 7200 + 180 + 4)), "1d 2h 03m 04s");
    }

    #[test]
    fn the_three_slowest_steps_are_kept_in_order() {
        let mut s = Span::new();
        for (i, secs) in [5u64, 50, 20, 70, 1].into_iter().enumerate() {
            s.record("bash", &format!("cmd{i}"), i as u64, S(secs), i == 3, false);
        }
        let top = s.slowest();
        let took: Vec<_> = top.iter().map(|t| t.took.as_secs()).collect();
        assert_eq!(took, [70, 50, 20]);
        assert!(top[0].failed);
        assert!(s.report("Goal \"x\" met", S(300), false).contains("Slowest: cmd3 1m 10s (failed); cmd1 50s;"));
    }

    #[test]
    fn the_report_has_a_header_task_line_work_facts_and_a_breakdown() {
        let mut s = Span::new();
        s.record("jobs", "jobs output", 1, S(60), false, true);
        s.record("bash", "ls", 2, S(10), true, false);
        s.record("bash", "ls", 2, S(10), false, false);
        s.record("task", "task: x", 3, S(20), false, false);
        s.edit(&["a".into()]);
        s.edit(&["a".into()]);
        s.edit(&["b".into()]);
        s.model_turn();
        let r = s.report("Goal \"fix\" met", S(200), false);
        assert!(r.starts_with("[nexo analytics | measured by nexo, not written by the person | no reply needed]\nGoal \"fix\" met in 3m 20s."), "{r}");
        assert!(
            r.contains("Work: 4 tool calls (3 edits in 2 files, 1 failed, 1 repeated), 1 sub-agent, 1 model turn."),
            "{r}"
        );
        assert!(r.contains("waiting on jobs 1m 00s (30%)"), "{r}");
        assert!(r.contains("failed calls 10s (5%)"), "{r}");
        assert!(r.contains("model 1m 40s (50%)"), "{r}");
        assert!(r.ends_with("otherwise ignore this."), "{r}");
        assert!(!r.contains("the person's message"), "{r}");
        assert!(r.len() < 1100, "{}", r.len());
    }

    #[test]
    fn zero_parts_and_small_shares_are_left_out() {
        let mut s = Span::new();
        s.record("bash", "bash ls", 1, S(1), false, false);
        let r = s.report("Goal \"x\" met", S(100), false);
        assert!(r.contains("Work: 1 tool call."), "{r}");
        for no in ["failed", "repeated", "sub-agent", "model turn", "edit", "waiting", "0 "] {
            assert!(!r.contains(no), "{no}: {r}");
        }
        assert!(r.contains("Time went to: model 1m 39s (99%)."), "{r}");
    }

    #[test]
    fn a_todo_list_reports_once_on_the_change_to_all_done() {
        let mut t = Tracker::new();
        assert!(t.todo_seen(0, 2, "a; b").is_none());
        t.record("bash", "ls", 1, S(3), false, false);
        assert!(t.todo_seen(1, 2, "a; b").is_none());
        let r = t.todo_seen(2, 2, "a; b").expect("report");
        assert!(r.contains("\nTodo list \"a; b\" done in"), "{r}");
        assert!(r.contains("1 tool call"), "{r}");
        assert!(t.todo_seen(2, 2, "a; b").is_none());
        assert!(t.todo_seen(0, 3, "c").is_none());
        assert!(t.todo_seen(3, 3, "c").is_some());
    }

    #[test]
    fn the_task_text_is_capped() {
        let t = task_text(&"word ".repeat(100));
        assert_eq!(t.chars().count(), TASK_CHARS);
        assert!(t.ends_with('…'));
        assert_eq!(task_text("  a \n b "), "a b");
    }

    #[test]
    fn labels_are_short_and_never_raw_json() {
        use serde_json::json;
        assert_eq!(label("goal", &json!({"action":"set","text":"check the date"})), "goal set \"check the date\"");
        assert_eq!(label("goal", &json!({"action":"done"})), "goal done");
        assert_eq!(label("todo", &json!({"items":[{"status":"done"},{"status":"open"}]})), "todo 1/2 done");
        assert_eq!(label("bash", &json!({"command":"date"})), "bash date");
        assert_eq!(
            label("bash", &json!({"command":"cargo test -p x --lib","description":"run tests"})),
            "bash \"run tests\""
        );
        assert_eq!(label("bash", &json!({"command":"cargo test -p x --lib"})), "bash cargo test -p");
        assert_eq!(
            label("task", &json!({"description":"nexo: hide command","prompt":"long"})),
            "task \"nexo: hide command\""
        );
        let u = label("mystery", &json!({"a":{"b":1},"c":"x"}));
        assert_eq!(u, "mystery");
        assert!(!u.contains('{'));
    }

    #[test]
    fn edit_and_write_labels_name_the_file() {
        use serde_json::json;
        let cases = [
            ("edit", json!({"path":"/a/b/tools.rs","old_string":"x"}), "edit tools.rs"),
            ("write", json!({"file_path":"README.md","content":"x"}), "write README.md"),
            ("edit", json!({"files":[{"path":"a.rs"},{"path":"b.rs"},{"path":"c.rs"}]}), "edit 3 files"),
            ("edit", json!({"files":[{"path":"a.rs"},{"path":"a.rs"}]}), "edit a.rs"),
            ("edit", json!({}), "edit"),
        ];
        for (n, a, want) in cases {
            assert_eq!(label(n, &a), want);
        }
        let long = "x".repeat(300);
        assert!(label("edit", &json!({"path": long})).chars().count() < 200);
    }

    #[test]
    fn labels_are_capped_with_an_ellipsis() {
        let long = "x".repeat(200);
        let l = label("goal", &serde_json::json!({"action":"set","text":long}));
        assert_eq!(l.chars().count(), LABEL_CHARS);
        assert!(l.ends_with('…'));
    }

    #[test]
    fn zero_second_steps_are_left_out_when_real_ones_exist() {
        let mut s = Span::new();
        s.record("bash", "bash date", 1, Duration::ZERO, false, false);
        s.record("bash", "bash sleep", 2, S(5), false, false);
        let r = s.report("Goal \"x\" met", S(9), false);
        assert!(r.contains("Slowest: bash sleep 5s."), "{r}");
    }

    #[test]
    fn all_zero_second_steps_leave_no_slowest_line() {
        let mut s = Span::new();
        s.record("bash", "bash ls", 1, Duration::ZERO, false, false);
        s.record("bash", "bash date", 2, Duration::from_millis(900), false, false);
        let r = s.report("Goal \"x\" met", S(9), false);
        assert!(!r.contains("Slowest"), "{r}");
    }

    #[test]
    fn only_steps_of_a_second_or_more_are_listed() {
        let mut s = Span::new();
        s.record("bash", "bash a", 1, Duration::ZERO, false, false);
        s.record("bash", "bash b", 2, S(2), false, false);
        s.record("bash", "bash c", 3, Duration::from_millis(400), false, false);
        let r = s.report("Goal \"x\" met", S(9), false);
        assert!(r.contains("Slowest: bash b 2s."), "{r}");
    }

    #[test]
    fn a_leading_cd_and_variables_are_stripped_from_a_command_label() {
        use serde_json::json;
        let l = |c: &str| label("bash", &json!({ "command": c }));
        assert_eq!(l("cd /home/x/ios && rg -n foo src"), "bash rg -n foo");
        assert_eq!(l("cd /a; FOO=1 BAR=2 cargo test -p x"), "bash cargo test -p");
        assert_eq!(l("cd /a && cd b && ls -la"), "bash ls -la");
        assert_eq!(l("cd /home/x/ios"), "bash cd /home/x/ios");
    }

    #[test]
    fn the_description_wins_over_the_command() {
        let l = label("bash", &serde_json::json!({"command":"cd /a && rg x","description":"find x"}));
        assert_eq!(l, "bash \"find x\"");
    }

    #[test]
    fn mcp_names_read_as_server_dot_tool() {
        assert_eq!(label("mcp__lvra__lv_knowledge", &serde_json::json!({"q":1})), "lvra.lv_knowledge");
        assert_eq!(short_name("mcp__a__b__c"), "a.b__c");
        assert_eq!(short_name("mcp__x"), "mcp__x");
    }

    #[test]
    fn identical_steps_in_a_row_merge() {
        let mut s = Span::new();
        s.record("bash", "bash rg x", 1, S(1), false, false);
        s.record("bash", "bash rg x", 2, S(2), false, false);
        s.record("bash", "bash ls", 3, S(1), false, false);
        s.record("bash", "bash rg x", 4, S(1), false, false);
        let r = s.report("Goal \"x\" met", S(9), false);
        assert!(r.contains("Slowest: bash rg x 2× 3s; bash ls 1s; bash rg x 1s."), "{r}");
    }

    #[test]
    fn the_trial_report_reads_clean() {
        let mut s = Span::new();
        for (i, (n, a)) in [
            ("bash", "cd /home/lctr/virtmgr-shared/AgentWorkspace/ios && ls"),
            ("bash", "cd /home/lctr/virtmgr-shared/AgentWorkspace/ios && cat x"),
            ("mcp__lvra__lv_knowledge", ""),
            ("read", ""),
            ("goal", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let args = if n == "bash" { serde_json::json!({"command": a}) } else { serde_json::json!({}) };
            s.record(n, &label(n, &args), i as u64, Duration::ZERO, false, false);
            s.model_turn();
        }
        let r = s.report("Goal \"Comprueba si la UI…\" met", S(23), false);
        println!("{r}");
        assert!(!r.contains("Slowest"), "{r}");
        assert!(r.contains("Time went to: model 23s (100%)."), "{r}");
    }
}

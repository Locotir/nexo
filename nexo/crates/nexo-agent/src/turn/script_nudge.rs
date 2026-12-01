//! `[agent] script_nudge`: tells the model when it does the same by hand again and again. When the same block of
//! one to three tool rounds has run three times in a row in a turn, each time with different outputs, the result of
//! the last round gets one line, once per pattern per turn. Identical outputs are `agent.loop_guard`'s case, and
//! waits and polls are left out: nobody can script those away. Text nexo adds to a result already sent: no request.
//! Not the person's words: framed `[nexo]`.
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use super::Part;
use serde_json::Value;

/// How many times in a row a block has to run before the note.
const TIMES: usize = 3;
/// The longest block of rounds that counts as one pattern.
const BLOCK: usize = 3;
/// How many rounds are remembered: enough for `TIMES` blocks of `BLOCK` rounds.
const KEEP: usize = TIMES * BLOCK;
const WORDS: usize = 2;

/// Tools whose calls a script could do instead; any other tool (sub-agents, browser, memory...) is not counted.
fn scriptable(tool: &str) -> bool {
    matches!(tool, "bash" | "read" | "grep" | "glob" | "ls")
}

/// Words that only wrap a command (`timeout 40 cargo test`), and with it the number that follows.
const WRAPPERS: &[&str] = &["timeout", "nice", "time", "env", "command"];

/// `python3 run.py`, `cargo test`, `tail log`: the first words of a command up to its first flag, quote, variable or
/// assignment, without `cd dir &&`, `VAR=x` or a wrapper before it and with paths cut to their file name.
fn command_shape(cmd: &str) -> Option<String> {
    let mut words: Vec<&str> = Vec::new();
    let mut rest = cmd.trim();
    // leading `cd dir &&`/`cd dir;`
    while let Some(r) = rest.strip_prefix("cd ") {
        match r.find("&&").map(|i| (i, 2)).into_iter().chain(r.find(';').map(|i| (i, 1))).min() {
            Some((i, n)) => rest = r[i + n..].trim_start(),
            None => return None,
        }
    }
    let first_segment = rest.split(['|', ';', '\n', '>']).next().unwrap_or("").split("&&").next().unwrap_or("");
    let mut it = first_segment.split_whitespace().peekable();
    while let Some(w) = it.next() {
        if words.is_empty() && w.contains('=') && !w.starts_with('-') {
            continue;
        }
        if words.is_empty() && WRAPPERS.contains(&w) {
            if it.peek().is_some_and(|n| n.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.')) {
                it.next();
            }
            continue;
        }
        if w.starts_with(['-', '"', '\'', '$']) || w.contains('=') {
            break;
        }
        words.push(w.rsplit('/').next().unwrap_or(w));
        if words.len() == WORDS {
            break;
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// The shape key of one call, or None when it is not counted: a wait or poll (`jobs`, `sleep`, `wait_until`), or a
/// tool a script cannot replace. File tools read `tool file-name`.
pub(super) fn shape(tool: &str, args: &Value) -> Option<String> {
    if !scriptable(tool) || args.get("wait_until").is_some() {
        return None;
    }
    let text = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    match tool {
        "bash" => {
            let key = command_shape(text("command")?)?;
            (key.split(' ').next() != Some("sleep")).then_some(key)
        }
        _ => {
            let path = text("path").or_else(|| text("file_path")).unwrap_or("");
            let file = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            Some(format!("{tool} {file}").trim_end().to_string())
        }
    }
}

fn out_hash(results: &[Part]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for r in results {
        if let Part::ToolResult { content, is_error, .. } = r {
            (serde_json::to_string(content).unwrap_or_default(), is_error).hash(&mut h);
        }
    }
    h.finish()
}

fn ordinal(n: usize) -> String {
    match n {
        1 => "1st".into(),
        2 => "2nd".into(),
        3 => "3rd".into(),
        n => format!("{n}th"),
    }
}

#[derive(Debug, Default)]
pub(super) struct ScriptNudge {
    /// The last rounds: the sorted shape keys of their calls and a hash of their outputs.
    rounds: Vec<(Vec<String>, u64)>,
    /// Patterns already told this turn.
    told: HashSet<Vec<Vec<String>>>,
}

impl ScriptNudge {
    /// A finished round: `calls` as asked, `results` as they came. The line to append to its last result when this
    /// round closes a pattern's third run in a row, else None.
    pub(super) fn round(&mut self, calls: &[(String, Value)], results: &[Part]) -> Option<String> {
        let mut keys: Vec<String> = calls.iter().filter_map(|(n, a)| shape(n, a)).collect();
        if keys.is_empty() {
            return None;
        }
        keys.sort();
        self.rounds.push((keys, out_hash(results)));
        if self.rounds.len() > KEEP {
            self.rounds.remove(0);
        }
        let n = self.rounds.len();
        for p in 1..=BLOCK.min(n / TIMES) {
            let block = |i: usize| &self.rounds[n - p * (i + 1)..n - p * i];
            let same = |a: &[(Vec<String>, u64)], b: &[(Vec<String>, u64)]| a.iter().zip(b).all(|(x, y)| x.0 == y.0);
            if !(same(block(0), block(1)) && same(block(1), block(2))) {
                continue;
            }
            let outs: Vec<Vec<u64>> = (0..TIMES).map(|i| block(i).iter().map(|r| r.1).collect()).collect();
            if outs[0] == outs[1] || outs[1] == outs[2] || outs[0] == outs[2] {
                continue;
            }
            let pattern: Vec<Vec<String>> = block(0).iter().map(|r| r.0.clone()).collect();
            // the same block seen from another round of it (`b, a` after `a, b`) is the same pattern
            let canon = (0..pattern.len()).map(|i| [&pattern[i..], &pattern[..i]].concat()).min().unwrap_or_default();
            if !self.told.insert(canon) {
                return None;
            }
            let what = pattern.iter().map(|r| r.join(" + ")).collect::<Vec<_>>().join(", then ");
            return Some(format!(
                "[nexo] {} time this turn: {what}. If you will keep doing this, put it in one script that runs it and prints only what you need.",
                ordinal(TIMES)
            ));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn res(text: &str) -> Vec<Part> {
        vec![Part::ToolResult { call_id: "x".into(), name: None, content: vec![Part::text(text)], is_error: false }]
    }
    fn run(n: &mut ScriptNudge, cmd: &str, out: &str) -> Option<String> {
        n.round(&[("bash".into(), json!({"command": cmd}))], &res(out))
    }
    fn read(n: &mut ScriptNudge, file: &str, out: &str) -> Option<String> {
        n.round(&[("read".into(), json!({"path": file}))], &res(out))
    }
    /// One run of the two-round pattern `python3 run.py`, then `read out.log`.
    fn pair(n: &mut ScriptNudge, i: usize) -> Option<String> {
        let a = run(n, "cd /w && python3 run.py --fast", &format!("ran {i}"));
        a.or(read(n, "/w/out.log", &format!("log {i}")))
    }

    #[test]
    fn shape_keys_drop_what_varies() {
        let b = |c: &str| shape("bash", &json!({"command": c}));
        assert_eq!(b("cd /x && FOO=1 python3 run.py --n 5 > o").as_deref(), Some("python3 run.py"));
        assert_eq!(b("timeout 40 cargo test -p a -- x").as_deref(), Some("cargo test"));
        assert_eq!(b("tail -n 30 /var/log/a.log").as_deref(), Some("tail"));
        assert_eq!(b("sed -n 1,5p f").as_deref(), Some("sed"));
        assert_eq!(shape("grep", &json!({"pattern": "x", "path": "src/a/b.rs"})).as_deref(), Some("grep b.rs"));
        assert_eq!(shape("read", &json!({"path": "/w/out.log"})).as_deref(), Some("read out.log"));
    }

    #[test]
    fn waits_and_other_tools_have_no_shape() {
        assert_eq!(shape("bash", &json!({"command": "sleep 30"})), None);
        assert_eq!(shape("bash", &json!({"command": "make", "wait_until": "x"})), None);
        assert_eq!(shape("jobs", &json!({"wait": 5})), None);
        assert_eq!(shape("task", &json!({"description": "x"})), None);
    }

    #[test]
    fn the_third_run_of_a_two_round_pattern_gets_the_note_once() {
        let mut n = ScriptNudge::default();
        assert!(pair(&mut n, 1).is_none());
        assert!(pair(&mut n, 2).is_none());
        let note = pair(&mut n, 3).expect("third run");
        assert!(note.starts_with("[nexo] 3rd time this turn: python3 run.py, then read out.log."), "{note}");
        assert!(pair(&mut n, 4).is_none());
        assert!(pair(&mut n, 5).is_none());
    }

    #[test]
    fn the_second_run_says_nothing() {
        let mut n = ScriptNudge::default();
        assert!(pair(&mut n, 1).is_none());
        assert!(pair(&mut n, 2).is_none());
    }

    #[test]
    fn identical_outputs_are_the_loop_guards_case() {
        let mut n = ScriptNudge::default();
        for _ in 0..5 {
            assert!(run(&mut n, "python3 run.py", "same").is_none());
        }
    }

    #[test]
    fn a_single_call_repeated_is_a_pattern_too() {
        let mut n = ScriptNudge::default();
        assert!(run(&mut n, "cargo test -p a", "1").is_none());
        assert!(run(&mut n, "cargo test -p b", "2").is_none());
        assert!(run(&mut n, "cargo test", "3").unwrap().contains("cargo test"));
    }

    #[test]
    fn waits_never_fire_nor_break_a_pattern() {
        let mut n = ScriptNudge::default();
        for i in 0..6 {
            assert!(n.round(&[("jobs".into(), json!({"wait": 30}))], &res(&i.to_string())).is_none());
            assert!(run(&mut n, "sleep 20", &i.to_string()).is_none());
        }
    }

    #[test]
    fn a_break_in_the_pattern_starts_over() {
        let mut n = ScriptNudge::default();
        assert!(pair(&mut n, 1).is_none());
        assert!(pair(&mut n, 2).is_none());
        assert!(run(&mut n, "git status", "s").is_none());
        assert!(pair(&mut n, 3).is_none());
    }
}

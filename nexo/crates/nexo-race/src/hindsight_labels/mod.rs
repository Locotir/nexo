//! A labelled set for the hindsight trace: hand-written conversations where the truth is known (which tool
//! results the agent really used afterwards, which it did not), and the precision and recall of the trace on
//! it. `cargo test -p nexo-race hindsight_labels -- --nocapture` prints the table.

use serde_json::{json, Value};

use crate::hindsight::{Interner, Tracer, UKind};

mod unused;
mod used;

enum S {
    /// the person writes
    U(&'static str),
    /// the agent answers in text
    A(&'static str),
    /// the agent thinks
    T(&'static str),
    /// the agent calls a tool (id, name, input)
    C(&'static str, &'static str, Value),
    /// the result of a call (id, text)
    R(&'static str, String),
}
use S::{A, C, R, T, U};

struct Case {
    name: &'static str,
    steps: Vec<S>,
    /// ids of the results the agent used later; every other result is one it did not
    used: Vec<&'static str>,
}

fn numbered(text: &str) -> String {
    text.lines().enumerate().map(|(i, l)| format!("{:>6}\t{l}\n", i + 1)).collect()
}

fn read(id: &'static str, path: &str) -> S {
    C(id, "read", json!({ "file_path": path }))
}

fn bash(id: &'static str, cmd: &str) -> S {
    C(id, "bash", json!({ "command": cmd }))
}

const STORE: &str = "import time

class SessionStore:
    def __init__(self, ttl_seconds):
        self.ttl_seconds = ttl_seconds
        self._entries = {}

    def put(self, key, value):
        self._entries[key] = (value, time.time() + self.ttl_seconds)

    def purge_expired(self, now):
        dead = [k for k, e in self._entries.items() if e[1] < now]
        for k in dead:
            del self._entries[k]
        return len(dead)
";

const HELPERS: &str = "def pick(items, default):
    if not items:
        return default
    return items[0]

def first_word(text):
    parts = text.split()
    return parts[0] if parts else None
";

const OTHER: &str = "def pick_last(items, default):
    if not items:
        return default
    return items[-1]
";

fn cases() -> Vec<Case> {
    let mut all = used::cases();
    all.extend(unused::cases());
    all
}

fn run(case: &Case) -> Vec<(String, bool, bool)> {
    let mut int = Interner::default();
    let mut tr = Tracer::default();
    let mut ids: Vec<&str> = Vec::new();
    for s in &case.steps {
        let m = match s {
            U(t) => json!({"role": "user", "content": [{"type": "text", "text": t}]}),
            A(t) => json!({"role": "assistant", "content": [{"type": "text", "text": t}]}),
            T(t) => json!({"role": "assistant", "content": [{"type": "thinking", "thinking": t}]}),
            C(id, name, input) => {
                json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]})
            }
            R(id, t) => {
                ids.push(id);
                json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": t}]})
            }
        };
        tr.add(m, &mut int);
    }
    let results: Vec<&crate::hindsight::Unit> = tr.units.iter().filter(|u| u.kind == UKind::Result).collect();
    assert_eq!(results.len(), ids.len(), "{}", case.name);
    results
        .iter()
        .zip(ids)
        .map(|(u, id)| (format!("{}/{id}", case.name), case.used.contains(&id), !u.uses.is_empty()))
        .collect()
}

#[test]
fn the_labelled_set_is_large_enough() {
    assert!(cases().len() >= 40);
}

#[test]
fn hindsight_labels_precision_and_recall() {
    let (mut tp, mut fp, mut fneg, mut tn) = (0, 0, 0, 0);
    let (mut fps, mut fns) = (Vec::new(), Vec::new());
    for case in cases() {
        for (name, truth, got) in run(&case) {
            match (truth, got) {
                (true, true) => tp += 1,
                (false, true) => {
                    fp += 1;
                    fps.push(name)
                }
                (true, false) => {
                    fneg += 1;
                    fns.push(name)
                }
                (false, false) => tn += 1,
            }
        }
    }
    let precision = tp as f64 / (tp + fp).max(1) as f64;
    let recall = tp as f64 / (tp + fneg).max(1) as f64;
    println!("hindsight labels: tp {tp} fp {fp} fn {fneg} tn {tn} | precision {precision:.3} recall {recall:.3}");
    println!("false positives: {fps:?}");
    println!("false negatives: {fns:?}");
    assert!(fps.is_empty() && fns.is_empty(), "wrong labels: fp {fps:?} fn {fns:?}");
}

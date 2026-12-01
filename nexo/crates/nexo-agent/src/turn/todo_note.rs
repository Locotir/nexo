//! `[agent] goal_todo_note`: tells the model when its goal and its todo list disagree. The text rides on a tool
//! result the model already gets (the `goal` call that marks the goal met, the `todo` call that leaves items open
//! with no goal running), so it costs no request. Not the person's words: framed `[nexo …]`.
use serde_json::Value;

const SHOWN: usize = 5;
const TITLE_CHARS: usize = 60;

#[derive(Debug, Default)]
pub(super) struct TodoNote {
    /// Titles of the items of the last `todo` call that are not done (pending, in progress or without status).
    open: Vec<String>,
    /// Open items when the model was last told there was no goal; None when that no longer holds.
    told: Option<usize>,
}

fn title(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= TITLE_CHARS {
        return one;
    }
    let mut cut: String = one.chars().take(TITLE_CHARS - 1).collect();
    cut.push('…');
    cut
}

impl TodoNote {
    /// A `todo` call: the line to append when it leaves items open while no goal runs, once per change.
    pub(super) fn todo_seen(&mut self, args: &Value, goal_running: bool) -> Option<String> {
        self.open = args
            .get("items")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter(|i| !matches!(i.get("status").and_then(Value::as_str), Some("done" | "completed")))
                    .filter_map(|i| i.as_str().or_else(|| i.get("text").and_then(Value::as_str)))
                    .map(title)
                    .collect()
            })
            .unwrap_or_default();
        let n = self.open.len();
        if goal_running || n == 0 {
            self.told = None;
            return None;
        }
        let fire = self.told.is_none_or(|t| n > t);
        self.told = Some(n);
        fire.then(|| {
            format!(
                "[nexo] No goal is running and {n} todo item{} open; set a goal to keep working on {} across turns, or leave it if {} wait on the person.",
                if n == 1 { " is" } else { "s are" },
                if n == 1 { "it" } else { "them" },
                if n == 1 { "it waits" } else { "they" },
            )
        })
    }

    /// The `goal` call marks the goal met: a note listing the open items, if there are any.
    pub(super) fn goal_done(&mut self) -> Option<String> {
        let n = self.open.len();
        if n == 0 {
            return None;
        }
        self.told = Some(n);
        let mut list: Vec<String> = self.open.iter().take(SHOWN).map(|t| format!("\"{t}\"")).collect();
        if n > SHOWN {
            list.push(format!("and {} more", n - SHOWN));
        }
        Some(format!(
            "[nexo | measured by nexo, not written by the person] The todo list still has {n} open item{}: {}. If they belong to this work, resume the goal (goal resume) or set a new one; if they wait on the person, say so in your reply.",
            if n == 1 { "" } else { "s" },
            list.join(", ")
        ))
    }
}

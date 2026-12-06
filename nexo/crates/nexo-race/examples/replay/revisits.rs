//! Telling apart views a model cannot: the shape a view is compared by for revisits.

use super::*;

/// A view with what a model cannot tell apart left out: call ids, and the numbers in the curator's own lines
/// (a count that went up by one). A model sent a view of the same shape as one before, at a fixed
/// temperature, takes the same step again; a history that only ever grows never does this.
pub(super) fn shape(view: &[Value]) -> String {
    fn walk(v: &Value) -> Value {
        match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .filter(|(k, _)| *k != "id" && *k != "tool_use_id")
                    .map(|(k, x)| (k.clone(), walk(x)))
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(walk).collect()),
            Value::String(s) if s.contains("[curator]") => Value::String(
                s.lines()
                    .map(|l| {
                        if l.contains("[curator]") {
                            l.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect()
                        } else {
                            l.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            x => x.clone(),
        }
    }
    view.iter().map(|m| walk(m).to_string()).collect::<Vec<_>>().join("\n")
}

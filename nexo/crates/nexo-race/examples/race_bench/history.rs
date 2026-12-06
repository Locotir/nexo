//! Building scripted histories, and pricing a view against the previous one with a prefix cache.

use super::*;

pub(crate) fn msg(role: &str, content: impl Into<Value>) -> Value {
    json!({"role": role, "content": content.into()})
}

pub(crate) fn push_read(h: &mut Vec<Value>, path: &str, body: &str) {
    let id = format!("rd_{}", h.len());
    h.push(msg("assistant", json!([{"type":"tool_use","id":id,"name":"read","input":{"path":path}}])));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"content":body}])));
}

pub(crate) fn push_edit(h: &mut Vec<Value>, path: &str) {
    let id = format!("ed_{}", h.len());
    h.push(msg(
        "assistant",
        json!([{"type":"tool_use","id":id,"name":"edit","input":{"path":path,"old_string":"v1","new_string":"w2"}}]),
    ));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"content":format!("Edited {path} cleanly.")}])));
}

pub(crate) fn push_bash(h: &mut Vec<Value>, cmd: &str, body: &str, is_error: bool) {
    let id = format!("sh_{}", h.len());
    h.push(msg("assistant", json!([{"type":"tool_use","id":id,"name":"bash","input":{"command":cmd}}])));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"is_error":is_error,"content":body}])));
}

pub(crate) fn flatten_view_text(view: &[Value]) -> String {
    let mut s = String::new();
    for m in view {
        if let Some(t) = m["content"].as_str() {
            s.push_str(t);
            s.push('\n');
        } else if let Some(arr) = m["content"].as_array() {
            for b in arr {
                if let Some(t) = b["text"].as_str() {
                    s.push_str(t);
                    s.push('\n');
                }
                if let Some(c) = b["content"].as_str() {
                    s.push_str(c);
                    s.push('\n');
                }
            }
        }
    }
    s
}

/// Exact byte-level prefix KV-cache hit tokens against the previous call's view (ignoring trailing ephemeral blocks).
/// Normalizes plain string `content` into a 1-element text block array (matching `nexo-providers` wire encoding).
pub(crate) fn exact_prefix_hit_tokens(
    head: u64,
    prev: &[Value],
    prev_eph: usize,
    cur: &[Value],
    cur_eph: usize,
) -> (u64, u64) {
    let strip_eph = |v: &[Value], eph: usize| -> Vec<String> {
        v.iter()
            .enumerate()
            .map(|(i, m)| {
                let mut copy = m.clone();
                if let Some(s) = copy["content"].as_str().map(str::to_owned) {
                    copy["content"] = json!([{"type": "text", "text": s}]);
                }
                if eph > 0 && i + 1 == v.len() {
                    if let Some(arr) = copy.get_mut("content").and_then(Value::as_array_mut) {
                        let keep = arr.len().saturating_sub(eph);
                        arr.truncate(keep);
                    }
                }
                copy.to_string()
            })
            .collect()
    };
    let a = strip_eph(prev, prev_eph);
    let b = strip_eph(cur, cur_eph);
    let total_cur: u64 = head + cur.iter().map(|m| (m.to_string().len() as u64) / 4 + 4).sum::<u64>();
    if prev.is_empty() {
        return (0, total_cur);
    }
    let mut hit = head;
    for (sa, sb) in a.iter().zip(b.iter()) {
        if sa == sb {
            hit += (sb.len() as u64) / 4 + 4;
        } else {
            break;
        }
    }
    (hit.min(total_cur), total_cur)
}

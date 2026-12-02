//! Read-only, bounded relational lookup over caller-supplied session text.
use crate::{facts::keys, index::Index};

/// A source line selected by Race's experimental shared-key traversal. This is not proof
/// of causality, currency, or inclusion in a model request.
#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    pub source: usize,
    pub line: usize,
    pub quote: String,
}

/// Build a fresh index on explicit submission, never on each keystroke. The source indices
/// correspond to the input slice. Sampling and traversal limits are those of the live index.
pub fn search(sources: &[&str], query: &str) -> Vec<Hit> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut index = Index::default();
    for (i, text) in sources.iter().enumerate() {
        index.add_relation(i, text);
    }
    index.want_relation(sources.len(), query);
    index
        .relation_pick(
            |p| {
                let mut out = Vec::new();
                if let Some(line) = sources.get(p.0 as usize).and_then(|s| index.relation_line(p, s)) {
                    keys(line, &mut out);
                }
                out
            },
            |_| true,
        )
        .into_iter()
        .take(crate::index::REL_OUT)
        .filter_map(|p| {
            Some(Hit {
                source: p.0 as usize,
                line: p.1 as usize + 1,
                quote: index.relation_line(p, sources.get(p.0 as usize)?)?.to_owned(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_original_positions_and_is_read_only() {
        let sources = ["alpha 4872 fixed", "alpha 4872 broken", "unrelated filler"];
        let hits = search(&sources, "alpha 4872");
        assert!(hits.iter().any(|h| h.source == 0 && h.line == 1 && h.quote == sources[0]));
        assert!(hits.iter().any(|h| h.source == 1 && h.quote == sources[1]));
        assert!(search(&sources, "  ").is_empty());
    }
}

/// A bounded preview of a message in the last prepared view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotItem {
    pub id: usize,
    pub kind: String,
    pub stub: String,
    pub in_view: bool,
    pub related: Vec<usize>,
}

impl crate::Race {
    /// Inspect up to 256 recent messages without changing admission or recall state.
    /// Relations are shared-key links between previews, not causal claims.
    pub fn explore(&self, messages: &[serde_json::Value]) -> Vec<SnapshotItem> {
        let end = self.last.len().min(messages.len());
        let mut items: Vec<_> = (end.saturating_sub(256)..end)
            .map(|id| {
                let message = &messages[id];
                let text = crate::msg::text_of(message.get("content"));
                let stub = text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(240).collect();
                let kind = if message.get("content").and_then(serde_json::Value::as_array).is_some_and(|parts| {
                    parts.iter().any(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("tool_result"))
                }) {
                    "tool result"
                } else {
                    message.get("role").and_then(serde_json::Value::as_str).unwrap_or("message")
                };
                SnapshotItem {
                    id,
                    kind: kind.to_owned(),
                    stub,
                    in_view: self.last[id] != crate::State::Out,
                    related: Vec::new(),
                }
            })
            .collect();
        let keys: Vec<_> = items
            .iter()
            .map(|item| {
                let mut keys = Vec::new();
                crate::facts::keys(&item.stub, &mut keys);
                keys
            })
            .collect();
        for i in 0..items.len() {
            items[i].related = (0..items.len())
                .filter(|&j| i != j && keys[i].iter().any(|key| keys[j].binary_search(key).is_ok()))
                .take(8)
                .map(|j| items[j].id)
                .collect();
        }
        items
    }
}

#[cfg(test)]
mod snapshot_tests {
    #[test]
    fn snapshot_preserves_evicted_state_and_tool_text() {
        let mut race = crate::Race::new("").unwrap();
        race.last = vec![crate::State::Whole, crate::State::Out, crate::State::Cut];
        let messages = vec![
            serde_json::json!({"role": "user", "content": "topic4872 retained"}),
            serde_json::json!({"role": "user", "content": [{"type": "tool_result", "content": "topic4872 evicted\nline"}]}),
            serde_json::json!({"role": "assistant", "content": "topic4872 cut"}),
        ];
        let items = race.explore(&messages);
        assert_eq!(items.len(), 3);
        assert!(items[0].in_view);
        assert!(!items[1].in_view);
        assert!(items[2].in_view);
        assert_eq!(items[1].kind, "tool result");
        assert_eq!(items[1].stub, "topic4872 evicted line");
        assert!(items[0].related.contains(&1));
        assert_eq!(race.last[1], crate::State::Out);
    }
}

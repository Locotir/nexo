//! The five arms compared: what each sends the model from the same history.

use super::*;

#[derive(Clone, Copy)]
pub(crate) enum ArmKind {
    Plain,
    Autocompact,
    SimpleMask,
    RaceLegacy,
    Race,
}

impl ArmKind {
    pub(crate) const ALL: [ArmKind; 5] =
        [ArmKind::Plain, ArmKind::Autocompact, ArmKind::SimpleMask, ArmKind::RaceLegacy, ArmKind::Race];

    pub(crate) fn name(self) -> &'static str {
        match self {
            ArmKind::Plain => "Plain",
            ArmKind::Autocompact => "Autocompact",
            ArmKind::SimpleMask => "Simple Masking",
            ArmKind::RaceLegacy => "RACE (legacy)",
            ArmKind::Race => "RACE",
        }
    }
}

pub(crate) struct ArmRunner {
    pub(crate) kind: ArmKind,
    pub(crate) window: u64,
    pub(crate) long_above: Option<u64>,
    pub(crate) race: Option<Race>,
    /// For Autocompact: index up to which history was compacted into a lossy summary message.
    pub(crate) compact_start: usize,
    pub(crate) compact_summary: Option<String>,
    pub(crate) compact_count: usize,
}

impl ArmRunner {
    pub(crate) fn new(
        kind: ArmKind,
        window: u64,
        input: f64,
        cache_read: f64,
        cache_write: f64,
        long_above: Option<u64>,
    ) -> Self {
        let race = match kind {
            ArmKind::Plain | ArmKind::Autocompact => None,
            ArmKind::SimpleMask => {
                let mut r = Race::new("mode=mask;birth_squeeze=0").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
            ArmKind::RaceLegacy => {
                let mut r = Race::new("engine=legacy").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
            ArmKind::Race => {
                let mut r = Race::new("").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
        };
        Self { kind, window, long_above, race, compact_start: 0, compact_summary: None, compact_count: 0 }
    }

    pub(crate) fn est_tokens(msgs: &[Value]) -> i64 {
        msgs.iter().map(|m| (m.to_string().len() as i64) / 4 + 4).sum()
    }

    /// Produce `(view, tokens, overflowed, tail_blocks)`.
    pub(crate) fn view(&mut self, head: u64, history: &[Value], now: f64) -> (Vec<Value>, i64, bool, usize) {
        let budget = self.window.saturating_sub(head) as i64;
        match self.kind {
            ArmKind::Plain => {
                let v = history.to_vec();
                let tok = Self::est_tokens(&v);
                (v, tok, tok > budget, 0)
            }
            ArmKind::Autocompact => {
                let trigger = self.long_above.map_or(self.window, |l| self.window.min(l));
                let trigger_view = ((trigger as f64) * 0.85) as i64 - head as i64;
                let build = |start: usize, summary: &Option<String>| -> Vec<Value> {
                    let mut v = Vec::new();
                    if let Some(s) = summary {
                        v.push(json!({"role": "user", "content": s}));
                    }
                    let slice_start = if summary.is_some() { start } else { 0 };
                    v.extend(history[slice_start.min(history.len())..].iter().cloned());
                    v
                };
                let mut v = build(self.compact_start, &self.compact_summary);
                let mut tok = Self::est_tokens(&v);
                if tok > trigger_view && history.len() > 6 {
                    // Classic `/compact`: replace older ~70% with a high-level summary that keeps
                    // recent turns intact but drops buried line-level codes/records (honest model of LLM summarization).
                    let mut cut =
                        (history.len() * 7 / 10).max(self.compact_start + 2).min(history.len().saturating_sub(2));
                    while cut < history.len().saturating_sub(1) && history[cut]["role"] != "assistant" {
                        cut += 1;
                    }
                    let summary = format!(
                        "[compacted summary of messages 1..={cut}: processed {cut} earlier messages across repository files and archive sheets; exact raw tool dumps omitted to fit window]"
                    );
                    self.compact_start = cut;
                    self.compact_summary = Some(summary);
                    self.compact_count += 1;
                    v = build(self.compact_start, &self.compact_summary);
                    tok = Self::est_tokens(&v);
                }
                (v, tok, tok > budget, 0)
            }
            _ => {
                let r = self.race.as_mut().unwrap().view(head, history, now).unwrap();
                (r.view, r.tokens, r.tokens > budget, r.tail_blocks)
            }
        }
    }
}

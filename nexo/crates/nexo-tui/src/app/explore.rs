//! Local transcript search and read-only previews of the live curator, never a model request.
use super::*;

use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub(super) struct ExploreState {
    sources: Arc<Vec<(usize, &'static str, String)>>,
    race_only: bool,
    query: String,
    changed: Instant,
    generation: u64,
    submitted: bool,
    tx: mpsc::Sender<(u64, Vec<PickItem>)>,
    rx: mpsc::Receiver<(u64, Vec<PickItem>)>,
}

impl App {
    pub(super) fn explore(&mut self, query: Option<&str>) {
        let race_only = query.is_none() || query.is_some_and(|q| q.trim().eq_ignore_ascii_case("race"));
        if race_only {
            self.request_race();
        }
        // Bound work on the UI thread, and be explicit that this is a partial transcript.
        const MAX_BYTES: usize = 512 * 1024;
        const MAX_BLOCKS: usize = 2000;
        let mut sources = Vec::new();
        let mut bytes = 0usize;
        let mut partial = self.blocks.len() > MAX_BLOCKS;
        for (i, block) in self.blocks.iter().enumerate().rev().take(if race_only { 0 } else { MAX_BLOCKS }) {
            let (kind, text) = match block {
                Block::User { text, .. } => ("person", text.as_str()),
                Block::Assistant { text, .. } => ("assistant", text.as_str()),
                Block::Tool { output: Some(out), .. } if !out.is_error => ("tool output", out.content.as_str()),
                _ => continue,
            };
            if bytes.saturating_add(text.len()) > MAX_BYTES {
                partial = true;
                break;
            }
            bytes += text.len();
            sources.push((i, kind, text.to_owned()));
        }
        sources.reverse();
        let title = if race_only {
            "RACE · last prepared view · bounded preview · shared-key relations"
        } else if partial {
            "Explorer · PREVIEW, not sent · partial transcript · shared keys, not proof"
        } else {
            "Explorer · PREVIEW, not sent · shared keys, not proof"
        };
        let mut picker = Picker::new(PickKind::Explore, title, vec![], None);
        picker.paste(if race_only { "" } else { query.unwrap_or_default() });
        let (tx, rx) = mpsc::channel();
        self.explore_state = Some(ExploreState {
            sources: Arc::new(sources),
            race_only,
            query: picker.query.clone(),
            changed: Instant::now(),
            generation: 0,
            submitted: false,
            tx,
            rx,
        });
        self.modal = Some(Modal::Picker(picker));
    }

    pub(super) fn explore_tick(&mut self) {
        let Some(state) = &mut self.explore_state else { return };
        let Some(Modal::Picker(picker)) = &mut self.modal else {
            self.explore_state = None;
            return;
        };
        if picker.kind != PickKind::Explore {
            self.explore_state = None;
            return;
        }
        if picker.query != state.query {
            state.query.clone_from(&picker.query);
            state.generation = state.generation.wrapping_add(1);
            state.changed = Instant::now();
            state.submitted = false;
            picker.replace_items(vec![]);
            self.dirty = true;
        }
        while let Ok((generation, items)) = state.rx.try_recv() {
            if generation == state.generation {
                picker.replace_items(items);
                self.dirty = true;
            }
        }
        if !state.submitted && state.changed.elapsed() >= Duration::from_millis(150) {
            state.submitted = true;
            if state.race_only {
                picker.replace_items(race_picks(&self.race_items, &state.query));
                self.dirty = true;
                return;
            }
            if state.query.trim().is_empty() {
                return;
            }
            let sources = Arc::clone(&state.sources);
            let query = state.query.clone();
            let generation = state.generation;
            let tx = state.tx.clone();
            std::thread::spawn(move || {
                let texts: Vec<_> = sources.iter().map(|s| s.2.as_str()).collect();
                let items = nexo_race::explore::search(&texts, &query)
                    .into_iter()
                    .map(|hit| {
                        let (i, kind, _) = &sources[hit.source];
                        let quote = crate::render::wrap::one_line(&hit.quote);
                        let lower = quote.to_lowercase();
                        let terms: Vec<_> =
                            query.split_whitespace().filter(|t| lower.contains(&t.to_lowercase())).collect();
                        let hint = if terms.is_empty() {
                            "Related by shared keys".into()
                        } else {
                            format!("Matched: {}", terms.join(", "))
                        };
                        PickItem { label: format!("#{i} {kind}:{} · {quote}", hit.line), value: i.to_string(), hint }
                    })
                    .collect();
                let _ = tx.send((generation, items));
            });
        }
    }
}

pub(super) fn race_hits(items: &[nexo_core::agent::RaceItem], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            format!("{} {} {} {:?}", item.id, item.kind, item.stub, item.related)
                .to_lowercase()
                .contains(&query)
                .then_some(i)
        })
        .collect()
}

fn race_label(item: &nexo_core::agent::RaceItem) -> String {
    format!("RACE #{} · {} · {} · {}", item.id, if item.in_view { "in view" } else { "evicted" }, item.kind, item.stub)
}

fn race_picks(items: &[nexo_core::agent::RaceItem], query: &str) -> Vec<PickItem> {
    let mut indices = if query.trim().is_empty() { (0..items.len()).collect() } else { race_hits(items, query) };
    indices.sort_by_key(|&i| !items[i].in_view);
    indices
        .into_iter()
        .map(|i| {
            let item = &items[i];
            PickItem {
                label: race_label(item),
                value: format!("race:{}", item.id),
                hint: format!("links: {}", item.related.iter().map(usize::to_string).collect::<Vec<_>>().join(", ")),
            }
        })
        .collect()
}

impl App {
    pub(super) fn request_race(&mut self) {
        self.race_request = self.race_request.wrapping_add(1);
        self.race_items.clear();
        // The command inspects the main agent, never the sub-agent transcript on show.
        if !self.in_sub() {
            self.send(AgentCommand::RaceSnapshot { request: self.race_request });
        }
    }

    pub(super) fn on_race_snapshot(&mut self, request: u64, items: Vec<nexo_core::agent::RaceItem>) {
        if request != self.race_request || self.in_sub() {
            return;
        }
        self.race_items = items;
        if self.search.is_some() {
            self.rematch();
        }
        if let Some(state) = &mut self.explore_state {
            if state.race_only {
                state.submitted = false;
            }
        }
        self.dirty = true;
    }

    pub(crate) fn race_search_label(&self, index: usize) -> Option<String> {
        self.race_items.get(index).map(race_label)
    }

    pub(crate) fn open_race_search_hit(&mut self) -> bool {
        let Some(id) = self.search.as_ref().and_then(|s| {
            s.current
                .checked_sub(s.matches.len())
                .and_then(|i| s.race_matches.get(i))
                .and_then(|&i| self.race_items.get(i))
                .map(|item| item.id)
        }) else {
            return false;
        };
        self.open_race_item(id);
        true
    }

    pub(super) fn open_race_item(&mut self, id: usize) {
        if self.in_sub() {
            return;
        }
        let Some(item) = self.race_items.iter().find(|item| item.id == id).cloned() else { return };
        if let Some(&block) = self.history_blocks.get(&id).filter(|&&i| i < self.blocks.len()) {
            if let Some(group) = self.group_of(block).filter(|&g| self.is_folded(g)) {
                self.toggle_group(group);
            }
            if self.is_folded(block) {
                self.toggle_block(block);
            }
            self.scroll_into_view(block);
            self.flash(&race_label(&item));
            return;
        }
        // No proven transcript mapping: keep the preview local and let links be browsed.
        self.explore_state = None;
        let mut rows = Vec::new();
        let chars: Vec<_> = item.stub.chars().collect();
        for chunk in chars.chunks(64) {
            rows.push(PickItem { label: chunk.iter().collect(), value: String::new(), hint: String::new() });
        }
        for related in &item.related {
            let label = self
                .race_items
                .iter()
                .find(|other| other.id == *related)
                .map(race_label)
                .unwrap_or_else(|| format!("RACE #{related}"));
            rows.push(PickItem { label, value: format!("race:{related}"), hint: "shared-key link".into() });
        }
        let title = format!(
            "RACE #{} · {} · {} · relations (shared keys)",
            item.id,
            if item.in_view { "in view" } else { "evicted" },
            item.kind
        );
        self.modal = Some(Modal::Picker(Picker::new(PickKind::Explore, &title, rows, None)));
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::app;

    #[test]
    fn transcript_and_race_hits_are_merged_and_marked() {
        use ratatui::{backend::TestBackend, Terminal};
        let (mut app, _) = app();
        app.opts.animations = false;
        app.push(Block::User { text: "needle in transcript".into(), at: None, looped: None });
        app.open_search();
        app.search.as_mut().unwrap().query = "needle".into();
        app.on_race_snapshot(
            app.race_request,
            vec![
                nexo_core::agent::RaceItem {
                    id: 8,
                    kind: "user".into(),
                    stub: "needle missing".into(),
                    in_view: false,
                    related: vec![9],
                },
                nexo_core::agent::RaceItem {
                    id: 9,
                    kind: "user".into(),
                    stub: "needle retained".into(),
                    in_view: true,
                    related: vec![8],
                },
            ],
        );
        let search = app.search.as_ref().unwrap();
        assert!(!search.matches.is_empty());
        assert_eq!(search.race_matches.len(), 2);
        let first = search.matches.len();
        app.search.as_mut().unwrap().current = first;
        let mut term = Terminal::new(TestBackend::new(150, 35)).unwrap();
        let start = Instant::now();
        crate::draw_frame(&mut term, &mut app).unwrap();
        println!("RACE search draw_us={}", start.elapsed().as_micros());
        let text = crate::ui::rows_of(term.backend().buffer()).join("\n");
        assert!(text.contains("evicted"), "{text}");
        app.search.as_mut().unwrap().current = first + 1;
        crate::draw_frame(&mut term, &mut app).unwrap();
        let text = crate::ui::rows_of(term.backend().buffer()).join("\n");
        assert!(text.contains("in view"), "{text}");
        let picks = race_picks(&app.race_items, "");
        assert!(picks[0].label.contains("in view"));
        assert!(picks[1].hint.contains('9'));
        assert!(app.open_race_search_hit());
        assert!(matches!(&app.modal, Some(Modal::Picker(p)) if p.title.contains("relations")));
        // A proven source navigates instead of opening the preview.
        app.modal = None;
        app.history_blocks.insert(9, app.blocks.len() - 1);
        assert!(app.open_race_search_hit());
        assert!(app.modal.is_none());
        // The block is brought into sight (the reveal ends at once when it already fits) and named.
        assert!(app.status.as_ref().is_some_and(|(t, _)| t.contains("needle retained")), "{:?}", app.status);
        // A response from a previous search may not replace the live preview.
        app.on_race_snapshot(app.race_request.wrapping_sub(1), Vec::new());
        assert_eq!(app.race_items.len(), 2);
    }

    #[test]
    fn stale_generation_is_discarded() {
        let (mut app, _) = app();
        app.explore(Some("old"));
        let state = app.explore_state.as_mut().unwrap();
        state.tx.send((0, vec![PickItem { label: "stale".into(), value: "0".into(), hint: String::new() }])).unwrap();
        if let Some(Modal::Picker(p)) = &mut app.modal {
            p.query = "new".into();
        }
        app.explore_tick();
        assert!(matches!(&app.modal, Some(Modal::Picker(p)) if p.items.is_empty()));
    }
}

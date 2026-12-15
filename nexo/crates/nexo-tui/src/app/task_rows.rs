use super::Block;

/// Lookup for tool cards, task headers and their agent rows, scoped to the transcript on screen.
#[derive(Default)]
pub(super) struct TaskRows {
    pub(super) tools: std::collections::HashMap<String, usize>,
    pub(super) cards: std::collections::HashMap<String, usize>,
    pub(super) by_call: std::collections::HashMap<String, Vec<usize>>,
    pub(super) by_run: std::collections::HashMap<String, usize>,
    /// Number of currently running `Block::Agent` rows per `task` call id.
    running_by_call: std::collections::HashMap<String, usize>,
    /// Sorted indices of `task` tool card blocks that currently have at least one running agent row.
    running_cards: Vec<usize>,
}

impl TaskRows {
    pub(super) fn call(run: &str) -> Option<&str> {
        let (call, job) = run.rsplit_once('#')?;
        job.parse::<u32>().ok().map(|_| call)
    }

    #[inline]
    pub(super) fn is_running_card(&self, at: usize) -> bool {
        !self.running_cards.is_empty() && self.running_cards.binary_search(&at).is_ok()
    }

    fn mark_running_card(&mut self, at: usize) {
        if let Err(pos) = self.running_cards.binary_search(&at) {
            self.running_cards.insert(pos, at);
        }
    }

    fn unmark_running_card(&mut self, at: usize) {
        if let Ok(pos) = self.running_cards.binary_search(&at) {
            self.running_cards.remove(pos);
        }
    }

    /// Index the block and return the launch card of an agent row if it is already here.
    pub(super) fn add(&mut self, block: &Block, at: usize) -> Option<usize> {
        match block {
            Block::Tool { name, id, .. } => {
                self.tools.insert(id.clone(), at);
                if name == "task" {
                    let is_first = !self.cards.contains_key(id);
                    if is_first {
                        self.cards.insert(id.clone(), at);
                        if self.running_by_call.get(id).copied().unwrap_or(0) > 0 {
                            self.mark_running_card(at);
                        }
                    }
                }
            }
            Block::Agent(run) => {
                self.by_run.insert(run.id.clone(), at);
                if let Some(call) = Self::call(&run.id) {
                    self.by_call.entry(call.to_owned()).or_default().push(at);
                    let card = self.cards.get(call).copied();
                    if run.running {
                        *self.running_by_call.entry(call.to_owned()).or_default() += 1;
                        if let Some(card) = card {
                            self.mark_running_card(card);
                        }
                    }
                    return card;
                }
            }
            _ => {}
        }
        None
    }

    pub(super) fn set_agent_running(&mut self, run_id: &str, was_running: bool, now_running: bool) {
        if was_running == now_running {
            return;
        }
        let Some(call) = Self::call(run_id) else { return };
        if now_running {
            *self.running_by_call.entry(call.to_owned()).or_default() += 1;
            if let Some(&card) = self.cards.get(call) {
                self.mark_running_card(card);
            }
        } else if let Some(count) = self.running_by_call.get_mut(call) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.running_by_call.remove(call);
                if let Some(&card) = self.cards.get(call) {
                    self.unmark_running_card(card);
                }
            }
        }
    }

    pub(super) fn shift(&mut self, from: usize, up: bool) {
        for at in self
            .tools
            .values_mut()
            .chain(self.cards.values_mut())
            .chain(self.by_run.values_mut())
            .chain(self.by_call.values_mut().flatten())
            .chain(self.running_cards.iter_mut())
        {
            if *at >= from {
                if up {
                    *at += 1;
                } else {
                    *at -= 1;
                }
            }
        }
    }
}

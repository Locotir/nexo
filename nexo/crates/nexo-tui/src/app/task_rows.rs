use super::{App, Block};

/// Lookup for tool cards, task headers and their agent rows, scoped to the transcript on screen.
#[derive(Default)]
pub(super) struct TaskRows {
    pub(super) tools: std::collections::HashMap<String, usize>,
    /// Shell launches by job number. A resumed session can reuse a number.
    pub(super) launches: std::collections::HashMap<u32, Vec<usize>>,
    pub(super) cards: std::collections::HashMap<String, usize>,
    pub(super) by_call: std::collections::HashMap<String, Vec<usize>>,
    pub(super) by_run: std::collections::HashMap<String, usize>,
    /// Number of currently running `Block::Agent` rows per `task` call id.
    running_by_call: std::collections::HashMap<String, usize>,
    /// Sorted indices of `task` tool card blocks that currently have at least one running agent row.
    running_cards: Vec<usize>,
}

impl App {
    /// A description is a screen label only. Match the launch, not a nearby call or a similar title.
    pub(crate) fn job_description(&self, id: u32, command: &str, before: usize) -> Option<String> {
        let at = self.tasks.launches.get(&id)?.iter().rev().find(|&&i| i < before)?;
        // The live registry can reuse a saved job's number, even for the same command.
        if self.looks.get(*at)?.replayed != self.looks.get(before).is_some_and(|l| l.replayed) {
            return None;
        }
        let Block::Tool { args, .. } = self.blocks.get(*at)? else { return None };
        let source = ["command", "cmd", "script"].iter().find_map(|k| args.get(*k)?.as_str())?.trim();
        // Match the exact on-wire title (one line, at most 80 characters), not any prefix.
        if command != source {
            let short: String = source.lines().next()?.chars().take(80).collect();
            if short.len() == source.len() || command.strip_suffix('…') != Some(short.as_str()) {
                return None;
            }
        }
        crate::render::blocks::what_of(args)
    }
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
        // Group insertion already moved the two affected tools in join_group.
        let tools = (!up).then(|| self.tools.values_mut());
        for at in tools
            .into_iter()
            .flatten()
            .chain(self.cards.values_mut())
            .chain(self.launches.values_mut().flatten())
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

use super::Block;

/// Lookup for tool cards, task headers and their agent rows, scoped to the transcript on screen.
#[derive(Default)]
pub(super) struct TaskRows {
    pub(super) tools: std::collections::HashMap<String, usize>,
    pub(super) cards: std::collections::HashMap<String, usize>,
    pub(super) by_call: std::collections::HashMap<String, Vec<usize>>,
    pub(super) by_run: std::collections::HashMap<String, usize>,
}

impl TaskRows {
    pub(super) fn call(run: &str) -> Option<&str> {
        let (call, job) = run.rsplit_once('#')?;
        job.parse::<u32>().ok().map(|_| call)
    }

    pub(super) fn add(&mut self, block: &Block, at: usize) {
        match block {
            Block::Tool { name, id, .. } => {
                self.tools.insert(id.clone(), at);
                if name == "task" {
                    self.cards.entry(id.clone()).or_insert(at);
                }
            }
            Block::Agent(run) => {
                self.by_run.insert(run.id.clone(), at);
                if let Some(call) = Self::call(&run.id) {
                    self.by_call.entry(call.to_owned()).or_default().push(at);
                }
            }
            _ => {}
        }
    }

    pub(super) fn shift(&mut self, from: usize, up: bool) {
        for at in self
            .tools
            .values_mut()
            .chain(self.cards.values_mut())
            .chain(self.by_run.values_mut())
            .chain(self.by_call.values_mut().flatten())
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

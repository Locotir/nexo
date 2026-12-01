use super::*;

/// `[work]`: the workflow mode (`/work`), where a lead agent splits a goal into a plan of nodes and workers carry
/// them out. See `docs/work.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkConfig {
    /// `provider/model` of the coordinator that plans and reviews; none: the session's own model.
    pub coordinator_model: Option<String>,
    /// Whether a plan starts running as soon as it is made (default false: it waits for the person's go).
    pub auto_start: bool,
    /// Workers that run at the same time (default 4, at least 1).
    pub max_workers: u32,
    /// Tries a node gets before it is marked failed (default 2, at least 1).
    pub max_attempts: u32,
    /// Dollars one workflow may spend; none: no limit.
    pub max_cost: Option<f64>,
}

impl Default for WorkConfig {
    fn default() -> Self {
        Self { coordinator_model: None, auto_start: false, max_workers: 4, max_attempts: 2, max_cost: None }
    }
}

impl WorkConfig {
    /// Workers at once, never below 1.
    pub fn workers(&self) -> u32 {
        self.max_workers.max(1)
    }

    /// Tries per node, never below 1.
    pub fn attempts(&self) -> u32 {
        self.max_attempts.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let w = WorkConfig::default();
        assert_eq!((w.auto_start, w.max_workers, w.max_attempts), (false, 4, 2));
        assert!(w.coordinator_model.is_none() && w.max_cost.is_none());
    }

    #[test]
    fn parses_keys_and_keeps_defaults() {
        let w: WorkConfig =
            toml::from_str("coordinator_model = \"xai/grok\"\nauto_start = true\nmax_cost = 2.5").unwrap();
        assert_eq!(w.coordinator_model.as_deref(), Some("xai/grok"));
        assert!(w.auto_start);
        assert_eq!((w.max_workers, w.max_attempts, w.max_cost), (4, 2, Some(2.5)));
    }

    #[test]
    fn zero_limits_count_as_one() {
        let w: WorkConfig = toml::from_str("max_workers = 0\nmax_attempts = 0").unwrap();
        assert_eq!((w.workers(), w.attempts()), (1, 1));
    }

    #[test]
    fn whole_config_has_work_section() {
        let c: Config = toml::from_str("[work]\nmax_workers = 8").unwrap();
        assert_eq!(c.work.max_workers, 8);
        assert_eq!(Config::default().work, WorkConfig::default());
    }
}

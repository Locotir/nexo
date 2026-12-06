use serde::{Deserialize, Serialize};

/// Lifecycle of a work run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkState {
    Planning,
    #[default]
    Running,
    Paused,
    Stopped,
    Done,
    Failed,
}

impl WorkState {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkState::Planning => "planning",
            WorkState::Running => "running",
            WorkState::Paused => "paused",
            WorkState::Stopped => "stopped",
            WorkState::Done => "done",
            WorkState::Failed => "failed",
        }
    }

    /// The run can still change: not stopped, done or failed.
    pub fn is_live(self) -> bool {
        matches!(self, WorkState::Planning | WorkState::Running | WorkState::Paused)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConstraintKind {
    #[default]
    Allow,
    Deny,
}

/// A red line of a run, shown in the approval modal and injected into every worker package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraint {
    #[serde(default)]
    pub kind: ConstraintKind,
    pub text: String,
}

/// Limits of a run. 0 means "no limit" for cost and tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkBudget {
    #[serde(default)]
    pub max_cost_micros: u64,
    #[serde(default)]
    pub max_tokens: u64,
    #[serde(default = "default_max_workers")]
    pub max_workers: u8,
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u8,
}

fn default_max_workers() -> u8 {
    4
}

fn default_max_attempts() -> u8 {
    2
}

impl Default for WorkBudget {
    fn default() -> Self {
        Self {
            max_cost_micros: 0,
            max_tokens: 0,
            max_workers: default_max_workers(),
            max_attempts: default_max_attempts(),
        }
    }
}

/// What a run has used so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSpend {
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub cost_micros: u64,
    #[serde(default)]
    pub coordinator_rounds: u64,
}

/// Work mode data of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkMeta {
    pub objective: String,
    #[serde(default)]
    pub state: WorkState,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub ended_at: Option<u64>,
    #[serde(default)]
    pub constraints: Vec<Constraint>,
    #[serde(default)]
    pub budget: WorkBudget,
    #[serde(default)]
    pub spent: WorkSpend,
    /// Bumped by every replan.
    #[serde(default)]
    pub plan_rev: u32,
    /// Working directory the run was started in; empty when unknown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cwd: String,
}

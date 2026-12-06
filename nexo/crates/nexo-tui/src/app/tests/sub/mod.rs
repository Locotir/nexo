//! A sub-agent's conversation in the transcript area: the way in, the view, writing, the way out, the race.

use super::*;
use crate::render::blocks::TASK_HEAD;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
use nexo_core::subs::{SubInfo, SubItem, SubState, SubTranscript};

mod fixtures;
use fixtures::*;

mod navigation;
mod refresh;
mod stream;

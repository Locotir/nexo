//! Turn preparation and request construction.

use super::*;

mod init;
pub(super) use init::*;
mod inbox;
pub(super) use inbox::*;
mod attachments;
pub(super) use attachments::*;
mod request;
#[cfg(test)]
pub(super) use request::prepare;
#[cfg(test)]
use request::task_model_context;
pub(super) use request::{offered, prepare_priced, window_of};
mod view;
use view::{bare_goal_if_inventory_safe, check_words_of, view_with_map};
pub(super) use view::{
    collect_media, compact_threshold, refused_cap, request_only_tokens, request_tokens, view_ceiling, view_now,
    window_ceiling,
};
#[cfg(test)]
mod tests;

pub(crate) use request::reasoning_of;
pub(crate) use view::{fixed_tokens, learn_ratio, view_window};

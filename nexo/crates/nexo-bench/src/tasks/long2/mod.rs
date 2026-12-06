//! Long-context correlation tasks. Two read Don Quixote (Project Gutenberg #2000, fetched once at
//! setup and cached, never committed): the answer is a few quotes that must exist verbatim in the
//! chapter the answer names. One reads a small fictional web app and documents the request its own
//! front end sends, facts spread over pages, script, middleware and settings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use regex::Regex;

use super::{always, Task};
use crate::check::{read, Outcome, Part};
use crate::llmb::sha::hex;

mod book;
use book::*;
mod cite;
use cite::*;
mod quixote;
use quixote::*;
mod share;
use share::*;

/// The long2 tasks.
pub fn tasks() -> Vec<Task> {
    vec![
        quixote_windmills(),
        closed(quixote_windmills(), "quixote-windmills-closed"),
        quixote_island(),
        closed(quixote_island(), "quixote-island-closed"),
        quixote_thread(),
        closed(quixote_thread(), "quixote-insula-thread-closed"),
        share_request(),
    ]
}

#[cfg(test)]
mod tests;

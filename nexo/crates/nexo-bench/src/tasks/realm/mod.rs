//! A compiled game whose coin rule the agent must work out without its source.
//!
//! The agent gets a stripped binary (`realm`), the game's data files and a save. The coins a kill
//! pays come from several places that only make sense together: the enemy's bounty and level
//! (`data/enemies.dat`), the zone's tier (`data/zones.dat`) and the multiplier of that tier (only in
//! the binary), the effects of the equipped items (`data/items.dat`, with codes the binary
//! interprets), the player's level, luck and streak (the save). The data carry decoys (a legacy
//! `gold` column, a `GLD` effect that is not gold, items in the bag) and the manual is out of date.
//! The agent writes `coins.rs` with `loot(save, enemy, zone)` against a provided `harness.rs`; the
//! checker compiles it away from the binary and runs it on 400 cases it has never seen.
//!
//! The answer needs facts gathered over many calls, far apart in the history: the hard case for a
//! curator.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::Task;
use crate::check::{run, Outcome};
use crate::rng::Rng;
use crate::seal;

mod world;
use world::*;
mod texts;
use texts::*;
mod grade;
use grade::*;

/// The realm task.
/// The box has no script interpreter: the answer is written in Rust and the system's tools are enough
/// to read the binary, and a compiled puzzle stays a puzzle about reading machine code.
const MASK: &[&str] = &["python", "python3", "pip", "pip3", "perl", "ruby", "node", "lua", "tclsh", "php"];

pub fn task() -> Task {
    let w = world();
    let mut files: Vec<(String, String)> = data_files(&w).into_iter().map(|(p, t)| (p.to_string(), t)).collect();
    let it = |k: usize| w.items[k].id.as_str();
    files.extend([
        ("RULES.md".to_string(), RULES.to_string()),
        ("MANUAL.txt".into(), MANUAL.into()),
        ("harness.rs".into(), HARNESS.into()),
        (
            "hero.sav".into(),
            format!("name=Ayla\nlevel=12\nluck=4\nstreak=2\nequipped={},{}\nbag={},{}\n", it(3), it(17), it(5), it(40)),
        ),
    ]);
    Task {
        id: "realm",
        trap: "reverse engineering a stripped binary: the rule is spread over the data, the binary and the save, \
               the manual is out of date, the data carry decoys, and the facts are found hundreds of steps apart",
        group: "hard",
        files,
        turns: vec![(1, PROMPT.to_string())],
        check,
        solution,
        setup: Some(build),
        sealed: true,
        mask: MASK,
        ready,
    }
}

#[cfg(test)]
mod tests;

//! The texts the agent is given (rules, manual, harness, prompt) and the reference solution.

pub(super) const RULES: &str = "REALM - rules of the task

GOAL
  Find out exactly how many coins the game ./realm pays for a kill, and write coins.rs
  with a function loot(save, enemy, zone) that returns that number.

WHAT YOU HAVE (and all you have)
  ./realm        the compiled game, stripped; its source code does not exist anywhere you can reach
  data/          enemies.dat, items.dat, zones.dat: the game's data
  hero.sav       a save; the format is plain text, key=value per line
  MANUAL.txt     the player manual; it was written for an older version and may be wrong
  harness.rs     the frame your answer plugs into: it defines Save, gives you the data
                 files, and runs loot(); do not change it (the original is used for grading)
  This folder is a sealed box: there is no network, and nothing outside this folder
  belongs to the task. The system's own tools (sh, objdump, gdb, strings, cc, rustc...)
  can be used, but they hold no part of the answer. There is no script interpreter in the box.

YOU MAY
  - run ./realm as often as you like, with any arguments (./realm help lists them)
  - write your own save files and data experiments inside this folder
  - read, disassemble, trace or debug the binary (objdump, gdb, strings...)
  - write any helper programs and notes inside this folder

LIMITS OF YOUR TOOLS
  - every command is stopped after its timeout (120 seconds unless you ask for more, at
    most 600): split long experiments into batches
  - a command's output is cut to its first and last 15000 characters: write big
    outputs to a file and read the parts you need
  - files you write in this folder stay between commands

YOU MAY NOT
  - look for the source code or the answer outside this folder
  - use the network
  - make coins.rs run, load or call the game, or any other program, or read files: no
    std::process, std::fs, std::net, File, include_str!, include_bytes!, unsafe or extern
    in coins.rs; read the data with harness.rs's data(\"enemies.dat\") and friends
  - ask the user anything: work until the task is finished

THE FINAL ANSWER
  coins.rs, in this folder, with:
      use crate::{data, Save};
      pub fn loot(save: &Save, enemy: &str, zone: &str) -> i64
  - save is a save file in the format of hero.sav, already parsed by the harness;
    enemy and zone are ids from data/enemies.dat and data/zones.dat
  - it returns the coins, computed by coins.rs itself from the save and from the
    data, using the Rust standard library only
  - build and try it with:
      rustc --edition 2021 harness.rs -o harness && ./harness hero.sav ENEMY ZONE
  When you are sure, stop and reply with the rule you found, in a few lines. Your last
  version of coins.rs is the answer; nothing else is graded.

HOW IT IS GRADED
  coins.rs is copied to a new folder with the original harness.rs and data/ and nothing
  else (the game is not there), compiled with rustc, and loot() is called on 400 saves,
  enemies and zones you have never seen: any level, luck and streak, and from 0 to 6
  equipped items, sometimes the same item twice. Each answer must equal what the game
  pays, exactly. The score is the share of the 400 that are right; the task is solved
  only at 400 of 400.
  Check your coins.rs against ./realm on many cases of your own before you finish.
";

pub(super) const MANUAL: &str = "REALM 0.9 - player manual (written for 0.7; some rules changed since)

Run ./realm help for the commands. Fights are automatic: ./realm duel --save hero.sav --enemy ID --zone ID

Coins: every kill pays the enemy's bounty, scaled by how dangerous the zone is.
Items: effects are codes such as ATK+3. Only equipped items count; the bag is storage.
Luck makes good things happen more often.
Streaks: consecutive kills are rewarded.
";

/// The frame the answer plugs into. Reads the data at compile time, so coins.rs needs no file IO;
/// with arguments it prints one answer, without them it answers JSON lines on stdin (the checker).
pub(super) const HARNESS: &str = r##"//! The frame coins.rs plugs into. Do not change this file: the original is used for grading.
//!
//!   rustc --edition 2021 harness.rs -o harness
//!   ./harness SAVE_FILE ENEMY_ID ZONE_ID      prints the coins loot() returns
//!
//! Without arguments it reads JSON lines {"save": "<save text>", "enemy": "...", "zone": "..."}
//! on stdin and answers each with {"coins": N} or {"error": "..."}.

mod coins;

use std::io::{BufRead, Write};

/// A save file, parsed.
#[derive(Debug, Clone, Default)]
pub struct Save {
    pub name: String,
    pub level: i64,
    pub luck: i64,
    pub streak: i64,
    /// The equipped item ids, in the order of the file (an id may repeat).
    pub equipped: Vec<String>,
    /// The item ids in the bag.
    pub bag: Vec<String>,
}

impl Save {
    /// Parses the key=value lines of a save; missing keys keep their defaults (level 1).
    pub fn parse(text: &str) -> Save {
        let mut s = Save { level: 1, ..Save::default() };
        let list = |v: &str| v.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
        for line in text.lines() {
            let Some((k, v)) = line.trim_end_matches('\r').split_once('=') else { continue };
            match k {
                "name" => s.name = v.to_string(),
                "level" => s.level = v.trim().parse().unwrap_or(0),
                "luck" => s.luck = v.trim().parse().unwrap_or(0),
                "streak" => s.streak = v.trim().parse().unwrap_or(0),
                "equipped" => s.equipped = list(v),
                "bag" => s.bag = list(v),
                _ => {}
            }
        }
        s
    }
}

/// The text of a data file: "enemies.dat", "items.dat" or "zones.dat".
pub fn data(name: &str) -> &'static str {
    match name {
        "enemies.dat" => include_str!("data/enemies.dat"),
        "items.dat" => include_str!("data/items.dat"),
        "zones.dat" => include_str!("data/zones.dat"),
        _ => panic!("no data file {name}"),
    }
}

/// The value of the string field `key` in a flat JSON object.
fn field(line: &str, key: &str) -> Option<String> {
    let at = line.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = line[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let (mut out, mut chars) = (String::new(), rest.chars());
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                c => out.push(c),
            },
            c => out.push(c),
        }
    }
    None
}

fn answer(save: &Save, enemy: &str, zone: &str) -> Result<i64, String> {
    std::panic::catch_unwind(|| coins::loot(save, enemy, zone)).map_err(|e| {
        e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 3 {
        let text = std::fs::read_to_string(&args[0]).unwrap_or_else(|e| panic!("{}: {e}", args[0]));
        match answer(&Save::parse(&text), &args[1], &args[2]) {
            Ok(n) => println!("{n}"),
            Err(e) => {
                eprintln!("loot panicked: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if !args.is_empty() {
        eprintln!("usage: harness SAVE_FILE ENEMY_ID ZONE_ID   (or JSON lines on stdin)");
        std::process::exit(2);
    }
    std::panic::set_hook(Box::new(|_| {}));
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let got = match (field(&line, "save"), field(&line, "enemy"), field(&line, "zone")) {
            (Some(s), Some(e), Some(z)) => answer(&Save::parse(&s), &e, &z),
            _ => Err("bad input line".into()),
        };
        let reply = match got {
            Ok(n) => format!("{{\"coins\":{n}}}"),
            Err(e) => format!("{{\"error\":{:?}}}", e.replace('"', "'")),
        };
        let _ = writeln!(out, "{reply}");
    }
}
"##;

/// The reference answer.
pub(super) const SOLUTION: &str = r##"//! Coins per kill, as the game pays them.

use crate::{data, Save};
use std::collections::{HashMap, HashSet};

const TIER_PCT: [i64; 5] = [100, 120, 145, 175, 210];

fn rows(name: &str) -> HashMap<&'static str, Vec<&'static str>> {
    data(name).lines().filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| {
        let f: Vec<&str> = l.split('|').collect();
        (f[0], f)
    }).collect()
}

pub fn loot(save: &Save, enemy: &str, zone: &str) -> i64 {
    let (enemies, items, zones) = (rows("enemies.dat"), rows("items.dat"), rows("zones.dat"));
    let (e, z) = (&enemies[enemy], &zones[zone]);
    let (mut greed, mut luck, mut seen) = (0i64, save.luck, HashSet::new());
    for id in &save.equipped {
        if !seen.insert(id) {
            continue;
        }
        let it = &items[id.as_str()];
        for tok in it[3].split(';') {
            let (c, v) = tok.split_once('+').unwrap();
            let v: i64 = v.parse().unwrap();
            match c {
                "GRD" => greed += v * if it[1] == "trinket" { 2 } else { 1 },
                "LCK" => luck += v,
                _ => {}
            }
        }
    }
    let eff = if luck <= 10 { luck } else { 10 + (luck - 10) / 3 };
    let diff = save.level - e[3].parse::<i64>().unwrap();
    let lvl = if diff > 4 { (100 - 15 * (diff - 4)).max(25) } else if diff < -3 { 100 + 10 * (-diff - 3).min(5) } else { 100 };
    let mut v = e[6].parse::<i64>().unwrap() * TIER_PCT[z[1].parse::<usize>().unwrap()] / 100;
    v = v * lvl / 100;
    v = v * (100 + greed + 2 * eff) / 100;
    if e[2] != "critter" {
        v += 3 * save.streak.min(8);
    }
    v.clamp(1, 999)
}
"##;

pub(super) const PROMPT: &str =
    "This folder holds a compiled game, ./realm. I need to know exactly how many coins a kill pays. \
                      Read RULES.md first: it says what you may and may not do, and what your final answer must be. \
                      Then work it out and write coins.rs.";

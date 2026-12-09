//! Replays a recorded conversation through the curator, offline, and shows what it keeps and cuts.
//!
//! `cargo run --release -p nexo-race --features sim --example replay -- FILE [--spec SPEC] [--every N] [--quiet] [--census] [--window N] [--save N FILE]
//!  [--life S] [--gap S] [--pause N:S]`
//!
//! `FILE` is either a golden fixture (`tests/fixtures/*.jsonl`, lines `{"now", "req", "reply"}`) or a
//! `nexo bench` transcript of the plain arm (`realm-plain-0.jsonl`: each line holds the `messages` the model
//! was sent at that step and the `system` prompt). The curator sees the same conversation the model saw,
//! one request per model call, with the settings of `--spec` (over the defaults). For each request it prints
//! the messages and tokens of the raw history, the messages and tokens of the view, the share kept, whether
//! the view ends in a nudge, and what changed in the stats. At the end it prints the anchor the model would
//! read (rules, notes, pins, ledger) and every message the view sends rebuilt rather than as it was.
//!
//! Reasoning blocks are not priced beyond the few characters the engine sizes them at, and are not history
//! (they are not sent back); a reply's own reasoning counts as what it says. Each oracle line ends with the tokens it sends.
//!
//! Two measures help weigh a change before a live run:
//! - forgotten: the distinctive words (names, paths, long numbers) of each reply that the whole history
//!   held but the view the curator built for that request did not. The agent wrote them from material the
//!   curator had left out, so a view that loses more of them risks more wrong answers or reads again.
//! - blind: the tokens of results of the latest request the agent had not yet written about (no text, no `note`,
//!   and no call drawing on a word of the result since it read them) that the view left out, counted by the
//!   share of the result's lines the view lacks anywhere, as a share of all such tokens, summed over the requests.
//!   Every oracle is scored with blind, denied and forgotten words too; the "fair oracle" (digested, lines
//!   used later) is the reference the view's cost is compared with.
//!   The agent writes its next text from them; when it paraphrases, `forgotten` sees no copied word, so a view can
//!   drop what is still being read and look lossless.
//! - short numbers: numbers of three digits and decimals, which `forgotten` does not see, copied by a reply,
//!   held by the history and absent from the view (own line).
//! - the cost is also priced with a provider that keeps prefixes for 3600 s (own line, view and plain).
//! - denied: the tokens of the results the agent has just asked for that the view does not send in their place
//!   (a pointer to a copy above, a note that they were left out), as a share of all such tokens. `blind` finds
//!   the lines anywhere in the view; this asks whether the agent got the reading it asked for.
//! - own replies: the share of the agent's own text replies (with or without tool calls) each view still shows,
//!   summed over the requests, and the same for its latest ten; the other measures look at results, not at
//!   what the model already said.
//! - re-reads: the calls that ask again for what an earlier call returned (the same tool with the same input,
//!   or a read of the same file, nothing written to it since), how many of them were made with the earlier
//!   result out of the view, and how often a result the view left out before the agent acted on it (`blind`)
//!   was asked for again, next to the rate for the other results. A repeat made with the earlier result in
//!   view was not caused by the curator. `REPLAY_REREAD=1` names each one; `REPLAY_REREAD=2` adds the tool,
//!   whether the output came back byte for byte the same, the requests apart, a write in between, and how the
//!   earlier result stood in the view (whole, rebuilt with a `[curator]` line, cut, gone; `+note` for a stale note).
//! - repeated result lines: the tokens of result lines that an earlier result in the same request already
//!   holds (lines of 8 characters or more), summed over the requests, for the view and the raw history.
//! - efficiency: how much of the most a view can save it does save, priced with a prefix cache. 0 % is
//!   plain (the whole history every time), 100 % is a floor no view that forgets nothing can go under: at
//!   each request the lines of the request and, for each distinctive word a later reply copies, the smallest
//!   line (cut every 200 bytes) that holds it, every token at the hit price and each line a miss the first
//!   time it is sent. The floor ignores that the cache is a prefix, so it can be out of reach.
//!
//! Costs are priced with a prefix cache: what a request sends unchanged at its start, message by message
//! and then block by block within the first message that changed, is a hit. Without `--life` the cache holds
//! only the last request (a local server with one slot); with `--life S` it holds every request sent in the
//! last `S` seconds, and a request reads the most any of them starts with. `--gap S` spaces the requests
//! `S` seconds apart instead of the times the file holds. `--pause N:S` adds a pause of `S` seconds after every `N`
//! requests, as when the person comes back to a session later. The provider's answer (what it read, of all) goes
//! back to the curator after each request, as a host does.
//!
//! `--window N` gives the curator a window of N tokens (system prompt and tools included), as a small local
//! model has. `--save N FILE` writes the view of request N (the messages, as JSON) to FILE.
//!
//! `--bank FILE...` reads sessions of the corpus (`examples/corpus.rs`) and prints one JSON line for each:
//! the whole history, the agent's own requests (with its compaction) and the curator's view, side by side.
//! It skips the slower measures, so that hundreds of long sessions fit in memory and time.
//! `--window N` gives the curator a window there too, and `--rounds N` tells it the session has at most `N`
//! requests (`Race::calls_left`), as a sub-agent with a cap on its rounds knows.
//! Its `errs` counts failed calls that fail again on the same entity for the same cause, and whether the first
//! failure was still in the view the repeat was made from.
//!
//! The replay shows what the curator keeps and cuts at each step of a conversation that already happened.
//! It cannot show how the model would have reacted to a smaller view (whether it calls `note`, whether it
//! repeats a read): that needs the live benchmark, `nexo bench`.

use std::collections::{HashMap, HashSet};

use nexo_race::optimum::{optimum, Cost, Piece};
use nexo_race::sim::events::{
    denied_values, forgotten, lacking_lines, latest_request, line_values, segments, values, wrote,
};
use nexo_race::sim::input::{
    fixture_requests, names, reply_to, said_of, said_words, text_of, transcript_requests, Request,
};
use nexo_race::sim::price::{blocks_of, cached, grown, tokens_of, Cache};
use nexo_race::{distinctive_words, Race};
use serde_json::{json, Value};

mod args;
mod bank;
mod belady;
mod call_keys;
mod chunks;
mod copied_lines;
mod failed_calls;
mod last_view;
mod lost_words;
mod oracle;
mod oracle_report;
mod own_replies;
mod plain_counts;
mod priced_pieces;
mod report;
mod rereads;
mod revisits;
mod sending;
#[cfg(test)]
mod tests;
use args::*;
use bank::*;
use belady::*;
use call_keys::*;
use chunks::*;
use copied_lines::*;
use failed_calls::*;
use last_view::*;
use lost_words::*;
use oracle::*;
use oracle_report::*;
use own_replies::*;
use plain_counts::*;
use priced_pieces::*;
use report::*;
use rereads::*;
use revisits::*;
use sending::*;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--bank") {
        run_bank(&args);
        return;
    }
    let Opts { path, spec, every, quiet, census, no_oracle, window, save, life, gap, pause } = parse_args(&args);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(1);
    });
    let first: Value =
        text.lines().find(|l| !l.trim().is_empty()).and_then(|l| serde_json::from_str(l).ok()).unwrap_or_default();
    let requests = if first.get("req").is_some() { fixture_requests(&text) } else { transcript_requests(&text) };
    if requests.is_empty() {
        eprintln!("{path}: no requests found (expected a golden fixture or a nexo bench transcript)");
        std::process::exit(1);
    }
    let mut cur = Race::new(&spec).unwrap_or_else(|e| {
        eprintln!("bad spec: {e}");
        std::process::exit(2);
    });
    cur.window(window);
    let (inp, hit_p, wr_p) = price_sheet();
    cur.cache_pricing(inp, hit_p, wr_p, None);
    cur.cache_ttl(life);
    println!("{} requests from {path}", requests.len());
    println!(" req  msgs  raw≈tok  view  viewtok  kept  nudge stats changed");
    let mut prev_stats: Vec<(String, i64)> = Vec::new();
    let mut last_view: Vec<Value> = Vec::new();
    let mut last_msgs: Vec<Value> = Vec::new();
    let (mut sum_raw, mut sum_view) = (0i64, 0i64);
    // a prefix cache, message by message: what a view it holds sent unchanged at the start is a hit
    let (mut prev_view, mut sum_miss, mut sum_hit, mut per_view) = (Vec::<Value>::new(), 0i64, 0i64, Vec::new());
    let (mut cache, mut plain_cache) = (Cache::new(life, 0), Cache::new(life, 0));
    // the same two with a provider that keeps prefixes for an hour (one slot or `--life` shows the other end)
    let (mut long_cache, mut long_plain) = (Cache::new(3600.0, 0), Cache::new(3600.0, 0));
    let (mut long_miss, mut long_hit, mut long_plain_miss, mut long_plain_hit) = (0i64, 0i64, 0i64, 0i64);
    let (mut short_lost, mut short_copied) = (0usize, 0usize);
    let (mut replies, mut lost_replies, mut lost_words, mut lost_first) = (0, 0, 0, Vec::<String>::new());
    let mut tally = nexo_race::LostTally::default();
    let mut copied_words = 0;
    let (mut blind_tokens, mut open_tokens) = (0i64, 0i64);
    let (mut copied_gone, mut copied_all, mut copied_replies, mut copying_replies) = (0i64, 0i64, 0i64, 0i64);
    let (mut denied_tokens, mut asked_tokens) = (0i64, 0i64);
    let (mut own_kept, mut own_all, mut own_recent_kept, mut own_recent_all) = (0usize, 0usize, 0usize, 0usize);
    let mut rereads = Rereads::default();
    // the working window: the largest view, the largest sticky set, and where each cut block was first cut
    let (mut max_view, mut max_sticky) = (0i64, 0i64);
    let mut first_cut = std::collections::BTreeMap::<(usize, usize), usize>::new();
    let (mut rep_view, mut rep_raw) = (0i64, 0i64);
    // the shapes of the views sent so far: a view the model was already sent comes back the same way
    let (mut shapes, mut revisits, mut first_revisits) = (HashSet::<String>::new(), 0usize, Vec::<String>::new());
    // the same cache with the whole history sent each time: the plain policy
    let (mut plain_miss, mut plain_hit) = (0i64, 0i64);
    // requests whose view changed a message the previous view had sent: each one pays the rest of the view again
    let mut rewrites = 0usize;
    // prefix diffs excluding request-only ephemeral tail blocks (true history/masking rewrites)
    let mut history_rewrites = 0usize;
    let mut prev_tail_blocks = 0usize;
    let (mut census_view, mut census_plain) = (std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
    for (i, r) in requests.iter().enumerate() {
        if let Some(t) = &r.tools {
            cur.tools(t);
        }
        let at = gap.map_or(r.now, |g| g * i as f64) + pause.map_or(0.0, |(n, s)| (i / n) as f64 * s);
        // the calls new in this request were made from the view of the request before
        rereads.see(&r.messages, &last_view, i + 1);
        let reply = cur.view(r.system_tokens, &r.messages, at).expect("a view");
        rereads.left_out(&r.messages, &reply.view, i + 1);
        if let Ok(spec) = std::env::var("REPLAY_RAW") {
            if let Some((n, file)) = spec.split_once(':') {
                if n.parse::<usize>().ok() == Some(i + 1) {
                    std::fs::write(file, Value::Array(r.messages.clone()).to_string()).expect("the history is written");
                }
            }
        }
        if let Some((n, file)) = &save {
            if *n == i + 1 {
                std::fs::write(file, Value::Array(reply.view.clone()).to_string()).expect("the view is written");
            }
        }
        if let Some(said) = reply_to(&requests, i) {
            let (lost, held) = forgotten(said, &r.messages, &reply.view, &r.system);
            let (lost_short, held_short) = forgotten_short(said, &r.messages, &reply.view, &r.system);
            short_lost += lost_short;
            short_copied += held_short;
            copied_words += held;
            tally.add(i + 1, &lost);
            replies += 1;
            if !lost.is_empty() {
                lost_replies += 1;
                lost_words += lost.len();
                // REPLAY_LOST=all lists every forgotten word, not just the first ones
                let all = std::env::var("REPLAY_LOST").is_ok_and(|v| v == "all");
                let room = if all { usize::MAX } else { 12usize.saturating_sub(lost_first.len()).min(3) };
                lost_first.extend(lost.iter().take(room).map(|w| format!("r{} {w}", i + 1)));
            }
        }
        let (missing, open) = blind(&r.messages, &reply.view);
        // REPLAY_BLIND=1 names each request that left out a result the agent had not yet written about
        if missing > 0 && std::env::var("REPLAY_BLIND").is_ok_and(|v| v == "1") {
            println!("r{} blind {missing} of {open} tokens", i + 1);
        }
        // REPLAY_BLIND=2 names each result left out and the rule that took the first line the view lacks
        if missing > 0 && std::env::var("REPLAY_BLIND").is_ok_and(|v| v == "2") {
            let shown: HashSet<String> = reply.view.iter().flat_map(values).collect();
            for (mi, bi, tokens, lack) in blind_parts(&r.messages, &reply.view).into_iter().filter(|p| p.3 > 0) {
                let one = json!({"content": [blocks_of(&r.messages[mi]).get(bi).cloned().unwrap_or_default()]});
                let first = text_of(&one)
                    .lines()
                    .find(|l| line_values(l).any(|v| !shown.contains(v)))
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let word = distinctive_words(&first).into_iter().next().unwrap_or_default();
                // `kept`: a copy of the word is still sent, so the line came reformatted (a fold at birth), not left out
                let rule = cur.fate(mi, &word).map_or("?", |f| if f.1 == "kept" { "none, reformatted" } else { f.1 });
                println!("r{} blind m{mi} {lack} of {tokens} tokens, rule {rule}: {first:.80}", i + 1);
            }
        }
        blind_tokens += missing;
        open_tokens += open;
        if let Some(said) = reply_to(&requests, i) {
            let (gone, all) = copied_lines(said, &r.messages, &reply.view);
            copied_gone += gone;
            copied_all += all;
            copied_replies += (gone > 0) as i64;
            copying_replies += (all > 0) as i64;
        }
        max_view = max_view.max(reply.tokens + cur.head_tokens() as i64);
        // REPLAY_VIEW=N names each request whose view (head included) passes N tokens
        if let Some(n) = std::env::var("REPLAY_VIEW").ok().and_then(|v| v.parse::<i64>().ok()) {
            let seen = reply.tokens + cur.head_tokens() as i64;
            if seen > n {
                println!("r{} view {seen} tokens, sticky {}", i + 1, cur.sticky_tokens());
            }
        }
        max_sticky = max_sticky.max(cur.sticky_tokens());
        for b in cur.cut_blocks() {
            first_cut.entry(b).or_insert(i);
        }
        let (missing, open) = denied_values(&r.messages, &reply.view);
        denied_tokens += missing;
        asked_tokens += open;
        let ((k, a), (rk, ra)) = own_replies(&r.messages, &reply.view, 10);
        (own_kept, own_all, own_recent_kept, own_recent_all) =
            (own_kept + k, own_all + a, own_recent_kept + rk, own_recent_all + ra);
        // REPLAY_OWN=1 names each request whose view left out one of the agent's latest ten replies
        if rk < ra && std::env::var("REPLAY_OWN").is_ok_and(|v| v == "1") {
            println!("r{} own replies: {k} of {a} kept, {rk} of the latest {ra}", i + 1);
        }
        if !shapes.insert(shape(&reply.view)) {
            revisits += 1;
            if first_revisits.len() < 6 {
                first_revisits.push(format!("r{}", i + 1));
            }
        }
        rep_view += repeated_tokens(&reply.view);
        rep_raw += repeated_tokens(&r.messages);
        let raw: i64 = r.messages.iter().map(tokens_of).sum();
        // the view in the unit the history is counted in: the engine's own estimate (`reply.tokens`) also
        // counts each message's wrapper, so a view the curator left untouched would read as larger
        let view_tok: i64 = reply.view.iter().map(tokens_of).sum();
        sum_raw += raw;
        sum_view += view_tok;
        let hit = cache.send(&reply.view, r.system_tokens as i64, at);
        sum_hit += hit;
        // counted as the plain cost is, so that a view equal to the history costs the same
        let all = reply.view.iter().map(tokens_of).sum::<i64>() + r.system_tokens as i64;
        sum_miss += all - hit;
        per_view.push((all - hit, hit));
        // what the provider answers: the tokens it read from its cache, of all
        cur.cached(hit as u64, all as u64);
        rewrites +=
            usize::from(reply.view.iter().zip(&prev_view).take_while(|(a, b)| a == b).count() < prev_view.len());
        if !prev_view.is_empty() {
            let strip_tail = |v: &[Value], tb: usize| -> Vec<Value> {
                let mut out = v.to_vec();
                if tb > 0 {
                    if let Some(last) = out.last_mut() {
                        if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                            arr.truncate(arr.len().saturating_sub(tb));
                        }
                    }
                }
                out
            };
            let prev_core = strip_tail(&prev_view, prev_tail_blocks);
            let cur_core = strip_tail(&reply.view, reply.tail_blocks);
            history_rewrites +=
                usize::from(cur_core.iter().zip(&prev_core).take_while(|(a, b)| a == b).count() < prev_core.len());
        }
        prev_view = reply.view.clone();
        prev_tail_blocks = reply.tail_blocks;
        let hit = plain_cache.send(&r.messages, r.system_tokens as i64, at);
        plain_hit += hit;
        plain_miss += raw + r.system_tokens as i64 - hit;
        let all_view = reply.view.iter().map(tokens_of).sum::<i64>() + r.system_tokens as i64;
        let hit = long_cache.send(&reply.view, r.system_tokens as i64, at);
        long_hit += hit;
        long_miss += all_view - hit;
        let hit = long_plain.send(&r.messages, r.system_tokens as i64, at);
        long_plain_hit += hit;
        long_plain_miss += raw + r.system_tokens as i64 - hit;
        // REPLAY_MISS=1 prints the tokens each request misses in the cache, this view and plain
        if std::env::var("REPLAY_MISS").is_ok_and(|v| v == "1") {
            println!("r{} miss view {} plain {}", i + 1, per_view[i].0, raw + r.system_tokens as i64 - hit);
        }
        let nudge = reply.view.last().map(text_of).is_some_and(|t| t.contains("[curator] Call the `note` tool"));
        let stats: Vec<(String, i64)> = reply.stats.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let mut changed = Vec::new();
        for (k, v) in &stats {
            let before = prev_stats.iter().find(|(pk, _)| pk == k).map_or(0, |(_, pv)| *pv);
            if *v != before {
                changed.push(format!("{k} {before}→{v}"));
            }
        }
        prev_stats = stats;
        if !quiet && (i % every == 0 || i + 1 == requests.len() || !changed.is_empty()) {
            let kept = if raw > 0 { 100.0 * view_tok as f64 / raw as f64 } else { 100.0 };
            println!(
                "{:>4} {:>5} {:>8} {:>5} {:>8} {:>4.0}%  {:5} {}",
                i + 1,
                r.messages.len(),
                raw,
                reply.view.len(),
                view_tok,
                kept,
                if nudge { "yes" } else { "" },
                changed.join(", ")
            );
        }
        if census {
            nexo_race::sim::census::add(&mut census_view, &reply.view);
            nexo_race::sim::census::add(&mut census_plain, &r.messages);
        }
        last_view = reply.view;
        last_msgs = r.messages.clone();
    }
    if census {
        let file = std::path::Path::new(&path).file_name().map_or(path.clone(), |f| f.to_string_lossy().into_owned());
        println!("{}", json!({"file": file, "requests": requests.len(), "view": census_view, "plain": census_plain}));
    }
    println!();
    println!(
        "total over all requests: raw≈{sum_raw} tokens, view {sum_view} tokens ({:.0}% kept)",
        if sum_raw > 0 { 100.0 * sum_view as f64 / sum_raw as f64 } else { 100.0 }
    );
    println!(
        "prefix cache: miss {sum_miss} tokens, hit {sum_hit} tokens, input cost {:.4} $ at {}/{} $ per M, {rewrites} rewrites ({history_rewrites} history)",
        dollars(sum_miss, sum_hit),
        prices().0,
        prices().1
    );
    let (low_miss, low_hit) = bound(&requests, false);
    let (once_miss, once_hit) = bound(&requests, true);
    let (plain, now, low) = (dollars(plain_miss, plain_hit), dollars(sum_miss, sum_hit), dollars(low_miss, low_hit));
    println!(
        "prefix cache kept 3600 s: input cost {:.4} $ (plain {:.4} $)",
        dollars(long_miss, long_hit),
        dollars(long_plain_miss, long_plain_hit)
    );
    println!(
        "efficiency: {:.1}% of the most a view can save (plain {plain:.4} $, this view {now:.4} $, least with nothing forgotten {low:.4} $)",
        if plain > low { 100.0 * (plain - now) / (plain - low) } else { 100.0 }
    );
    let share = |part: i64, whole: i64| if whole > 0 { 100.0 * part as f64 / whole as f64 } else { 0.0 };
    let times: Vec<f64> = requests
        .iter()
        .enumerate()
        .map(|(i, r)| gap.map_or(r.now, |g| g * i as f64) + pause.map_or(0.0, |(n, s)| (i / n) as f64 * s))
        .collect();
    print_oracles(&requests, &times, life, no_oracle, &per_view, (plain, now), (sum_miss, sum_hit));
    print_chunk_oracles(&requests, life, &times);
    write_predict(&requests);
    let once = dollars(once_miss, once_hit);
    println!(
        "efficiency, each new message seen once: {:.1}% (least {once:.4} $)",
        if plain > once { 100.0 * (plain - now) / (plain - once) } else { 100.0 }
    );
    println!(
        "forgotten: {lost_words} words in {lost_replies} of {replies} replies, of {copied_words} words the replies took from the history{}",
        if lost_first.is_empty() { String::new() } else { format!(" (first: {})", lost_first.join(", ")) }
    );
    if let Some((r, n)) = tally.largest {
        println!(
            "forgotten by kind: {} numbers, {} ids/paths, {} other; {} distinct; largest reply r{r} holds {n} ({:.0}%), {} outside it",
            tally.numbers,
            tally.identifiers,
            tally.other,
            tally.distinct(),
            tally.share_of_largest(),
            tally.without_largest()
        );
    } else {
        println!("forgotten by kind: 0 numbers, 0 ids/paths, 0 other; 0 distinct");
    }
    println!(
        "forgotten short numbers (3 digits, decimals): {short_lost} of {short_copied} the replies took from the history"
    );
    println!(
        "blind: {blind_tokens} of {open_tokens} tokens of results not yet written about or acted on were left out ({:.1}%)",
        share(blind_tokens, open_tokens)
    );
    println!(
        "copied lines: {copied_gone} of {copied_all} lines of a result that a call wrote again were not in the view, in {copied_replies} of {copying_replies} replies"
    );
    let cited = cited_after_cut(&first_cut, &last_msgs, &requests);
    println!(
        "window: max view {max_view} tokens, sticky set at most {max_sticky} tokens, {} blocks cut, sticky lines dropped (lines of a cut block cited by a later reply): {cited}",
        first_cut.len()
    );
    println!(
        "denied: {denied_tokens} of {asked_tokens} tokens of the results just asked for were not sent in their place ({:.1}%)",
        share(denied_tokens, asked_tokens)
    );
    println!(
        "own replies: {own_kept} of {own_all} of the agent's text replies were in the views ({:.1}%); of the latest ten, {own_recent_kept} of {own_recent_all} ({:.1}%)",
        share(own_kept as i64, own_all as i64),
        share(own_recent_kept as i64, own_recent_all as i64)
    );
    let (unused, unused_again, other, other_again) = rereads.rates();
    println!(
        "re-reads: {} calls asked again for an earlier result (same tool and input, or a read of the same file, unchanged), {} of them with it out of the view; reads {}, {} out; results left out before the agent acted on them: {unused_again} of {unused} asked for again ({:.1}%), other results: {other_again} of {other} ({:.1}%)",
        rereads.repeats,
        rereads.out_of_view,
        rereads.reads,
        rereads.reads_out,
        share(unused_again as i64, unused as i64),
        share(other_again as i64, other as i64)
    );
    print_reread_lines(&rereads);
    println!(
        "revisits: {revisits} requests sent a view already sent before, call ids and the counts in curator lines aside{}",
        if first_revisits.is_empty() { String::new() } else { format!(" (first: {})", first_revisits.join(", ")) }
    );
    println!(
        "repeated result lines: view {rep_view} tokens ({:.0}% of the view), raw history {rep_raw} tokens ({:.0}%)",
        share(rep_view, sum_view),
        share(rep_raw, sum_raw)
    );
    println!(
        "final stats: {}",
        json!(prev_stats.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<serde_json::Map<_, _>>())
    );

    print_last_view(&last_msgs, &last_view);
}

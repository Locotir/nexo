use super::*;
use crate::run::sample as record;

fn head(repeats: u32) -> Header {
    Header {
        model: "deepseek-chat".into(),
        upstream: "https://api.deepseek.com/anthropic".into(),
        commit: "abc1234".into(),
        max_steps: 100,
        max_tokens: None,
        temperature: None,
        repeats,
        budget: Some(5.0),
        price: None,
        arm_order: None,
        skipped: vec![],
        stopped: None,
        spent: None,
        repro: None,
    }
}

#[test]
fn the_closed_book_score_is_printed_beside_the_open_one() {
    let mut recs = vec![
        record("quixote-island", "plain", 1.0, 0.5),
        record("quixote-island-closed", "plain", 0.4, 0.1),
        record("quixote-windmills", "plain", 1.0, 0.5),
        record("quixote-windmills-closed", "plain", 1.0, 0.1),
        record("lonely-closed", "plain", 1.0, 0.1),
    ];
    for r in &mut recs {
        r.ok = r.score >= 1.0;
    }
    let s = summary(&head(1), &recs);
    assert!(s.contains("## Closed-book control"), "{s}");
    assert!(s.contains("| quixote-island | plain | 1.00 | 1/1 | 0.40 | 0/1 | clean |"), "{s}");
    assert!(s.contains("| quixote-windmills | plain | 1.00 | 1/1 | 1.00 | 1/1 | CONTAMINATED"), "{s}");
    assert!(!s.contains("| lonely |"), "a closed task without its open twin has no row: {s}");
    let none = summary(&head(1), &[record("a", "plain", 1.0, 0.5)]);
    assert!(!none.contains("Closed-book"), "{none}");
}

#[test]
fn arms_get_a_totals_row_and_runs_a_row_each() {
    let mut recs =
        [record("a", "plain", 1.0, 0.5), record("b", "plain", 0.5, 0.25), record("a", "compact", 0.2075, 1.0)];
    recs[2].policy = "compact".into();
    recs[2].compact_at = Some(100_000);
    recs[2].compactions = 2;
    recs[2].rewrites = 2;
    let s = summary(&head(1), &recs);
    assert!(s.contains("| `deepseek-chat` | `abc1234` | 100 | default | default | 1 | $5 | **$1.7500** |"), "{s}");
    assert!(!s.contains("## Parts"), "no task has parts: {s}");
    assert!(s.contains("| plain | plain | 2 | 0 | 0 | 1/2 | 0.7500 | 20.0 | 75.00% | 20 | 22 | 2000 | 10000 | 0 | 600 | 0.7500 | 25.0 | 4 | 6000 | 6000 | 0 | 0 |"), "{s}");
    assert!(s.contains("| compact | compact at 100000 | 1 | 0 | 0 | 0/1 | - | - | 20.75% |"), "{s}");
    assert!(
        s.contains(
            "| a | compact | 0/1 | - | - | 20.75% | 10 | 11 | 1000 | 5000 | 0 | 300 | 1.0000 | 12.5 | 2 | 6000 | 6000 | 2 | 2 |"
        ),
        "{s}"
    );
    assert!(s.contains("## Paired with plain"), "{s}");
    assert!(!s.contains("runs that were skipped"), "{s}");
    let billed = summary(&Header { spent: Some(2.0), ..head(1) }, &recs);
    assert!(billed.contains("| $5 | **$2.0000** |") && billed.contains("$0.2500 went to runs that were skipped"));
    assert!(
        s.contains(
            "| compact | 1 | 1 | -79.2 (not enough runs) | +0.5000 (not enough runs) | +0.0 (not enough runs) |"
        ),
        "one task: no interval: {s}"
    );
}

#[test]
fn counters_show_in_the_arms_runs_and_paired_tables() {
    let mut recs = vec![record("a", "plain", 1.0, 0.5), record("a", "cur", 1.0, 0.5)];
    recs[0].counters = crate::counters::Counters {
        recall_calls: 0,
        re_reads: 4,
        dup_lines: 20,
        result_lines: 100,
        ..Default::default()
    };
    recs[1].counters = crate::counters::Counters {
        recall_calls: 3,
        re_reads: 1,
        dup_lines: 5,
        result_lines: 100,
        ..Default::default()
    };
    let s = summary(&head(1), &recs);
    assert!(s.contains("| recall calls | re-reads | needless | dup lines % |"), "{s}");
    assert!(s.contains("| 0 | 4 | 0 | 20.0 |\n"), "{s}");
    assert!(s.contains("| 3 | 1 | 0 | 5.0 |\n"), "{s}");
    assert!(
        s.contains(
            "| +3.0 (not enough runs) | -3.0 (not enough runs) | +0.0 (not enough runs) | -15.0 (not enough runs) |"
        ),
        "{s}"
    );
}

#[test]
fn the_paired_table_keeps_a_rerun_after_an_edit_out_of_the_needless_column() {
    // The baseline reruns its tests after each edit: five naive re-reads, none needless. The other
    // arm has fewer re-reads yet one needless repeat, so the needless delta may exceed the re-reads delta.
    let mut recs = vec![record("a", "plain", 1.0, 0.5), record("a", "cur", 1.0, 0.5)];
    recs[0].counters = crate::counters::Counters { re_reads: 5, ..Default::default() };
    recs[1].counters = crate::counters::Counters {
        re_reads: 2,
        needless: vec![crate::counters::Needless { at: 3, what: "read x".into() }],
        ..Default::default()
    };
    let s = summary(&head(1), &recs);
    assert!(s.contains("| Δ recall calls | Δ re-reads (naive) | Δ needless | Δ dup lines (points) |"), "{s}");
    assert!(s.contains("| +0.0 (not enough runs) | -3.0 (not enough runs) | +1.0 (not enough runs) |"), "{s}");
    // Same naive re-reads in both arms but no needless repeat in either: the needless delta is zero.
    recs[1].counters = crate::counters::Counters { re_reads: 0, ..Default::default() };
    let s = summary(&head(1), &recs);
    assert!(s.contains("| +0.0 (not enough runs) | -5.0 (not enough runs) | +0.0 (not enough runs) |"), "{s}");
}

#[test]
fn two_tasks_get_the_not_enough_runs_mark_and_repeats_are_numbered() {
    let mut recs = vec![
        record("a", "plain", 1.0, 0.5),
        record("b", "plain", 0.0, 0.5),
        record("a", "curator", 1.0, 0.25),
        record("b", "curator", 0.5, 0.25),
    ];
    recs[3].rep = 1;
    recs[3].finished = false;
    let s = summary(&head(2), &recs);
    assert!(
        s.contains(
            "| curator | 2 | 1 | +25.0 (not enough runs) | -0.2500 (not enough runs) | +0.0 (not enough runs) |"
        ),
        "{s}"
    );
    assert!(s.contains("| b #1 (stopped) | curator |"), "{s}");
}

#[test]
fn parts_get_a_matrix_rates_and_means_without_the_runs_the_budget_cut() {
    let part = |id: &str, ok: Option<bool>| crate::run::Part { id: id.into(), ok };
    let mut recs = vec![
        record("t", "plain", 0.5, 0.25),
        record("t", "plain", 1.0, 0.75),
        record("t", "cur", 0.5, 0.25),
        record("t", "cur", 0.0, 0.5),
    ];
    recs[0].parts = vec![part("p", Some(true)), part("q", Some(false))];
    recs[1].rep = 1;
    recs[1].parts = vec![part("p", Some(true)), part("q", Some(true))];
    recs[2].parts = vec![part("p", Some(true)), part("q", None)];
    recs[3].rep = 1;
    recs[3].stop = Some(Stop::Budget);
    recs[3].parts = vec![part("p", None), part("q", None)];
    let mut h = head(2);
    h.temperature = Some(0.0);
    let s = summary(&h, &recs);
    assert!(s.contains("| 100 | default | 0 | 2 |"), "{s}");
    assert!(s.contains("## Parts of t"), "{s}");
    assert!(s.contains("| arm | run | 1 | 2 | right | cost $ |\n|---|---|---|---|---|---|\n"), "{s}");
    assert!(s.contains("| plain | #0 | 1 | x | 1 | 0.2500 |"), "{s}");
    assert!(s.contains("| cur | #1 (budget) | · | · | 0 | 0.5000 |"), "{s}");
    assert!(s.contains("| plain | rate | 2/2 | 1/2 | | |"), "{s}");
    assert!(s.contains("| cur | rate | 1/1 | 0/1 | | |"), "{s}");
    assert!(s.contains("1 `p` · 2 `q`"), "{s}");
    assert!(s.contains("| arm | runs | right | cost $ | $ per right | Δ right vs plain |"), "{s}");
    assert!(s.contains("| plain | 2 | 1.50 ± 0.71 | 0.5000 ± 0.3536 | 0.3333 |  |"), "{s}");
    assert!(s.contains("| cur | 1 | 1.00 | 0.2500 | 0.2500 | -0.50 |"), "{s}");
}

fn grid(tasks: usize, reps: u32) -> Vec<Record> {
    let mut recs = Vec::new();
    for t in 0..tasks {
        for rep in 0..reps {
            for (arm, cost) in [("plain", 0.5), ("cur", 0.25 + t as f64 * 0.01)] {
                let mut r = record(&format!("t{t}"), arm, 1.0, cost);
                r.rep = rep;
                recs.push(r);
            }
        }
    }
    recs
}

#[test]
fn enough_tasks_and_repeats_show_the_interval() {
    let s = summary(&head(3), &grid(6, 3));
    assert!(!s.contains("(not enough runs)"), "{s}");
    assert!(s.contains("| cur | 6 | 3 | +0.0 [+0.0, +0.0] | -0.2250 ["), "{s}");
    let few_reps = summary(&head(2), &grid(6, 2));
    assert!(few_reps.contains("| cur | 6 | 2 | +0.0 (not enough runs) |"), "{few_reps}");
}

#[test]
fn budget_stopped_runs_are_listed_apart_and_capped_runs_counted() {
    let mut recs = grid(6, 3);
    recs[1].stop = Some(Stop::Budget);
    recs[1].finished = false;
    recs[3].stop = Some(Stop::MaxSteps);
    recs[3].finished = false;
    let s = summary(&head(3), &recs);
    assert!(s.contains("Left out (stopped by the budget): t0 cur #0."), "{s}");
    assert!(s.contains("cur: 1 run(s) of cur and plain hit the step cap"), "{s}");
    assert!(s.contains("| cur | 18 | 16 | 1 | 1 | 0 | 10.0 ["), "{s}");
}

#[test]
fn a_run_that_broke_is_marked_stopped_and_counted_apart() {
    let mut recs = grid(6, 3);
    recs[3].stop = Some(Stop::Error);
    recs[3].finished = false;
    recs[5].stop = Some(Stop::Timeout);
    recs[5].finished = false;
    let s = summary(&head(3), &recs);
    assert!(s.contains("| t0 #1 (stopped) | cur |"), "{s}");
    assert!(s.contains("| t0 #2 (stopped) | cur |"), "{s}");
    assert!(s.contains("| cur | 18 | 16 | 0 | 0 | 2 | "), "{s}");
}

#[test]
fn an_unpriced_model_shows_unknown_costs_and_cache_writes_get_a_column() {
    let mut recs = grid(1, 1);
    for r in &mut recs {
        r.estimated = true;
        r.cache_write = 777;
    }
    let s = summary(&head(1), &recs);
    assert!(s.contains("**unknown**"), "{s}");
    assert!(s.contains("Prices unknown"), "{s}");
    assert!(s.contains("| cache read | cache write | output |"), "{s}");
    assert!(s.contains("| 5000 | 777 | 300 | unknown |"), "{s}");
    assert!(!s.contains("0.5000"), "no guessed dollar figure: {s}");
}

#[test]
fn prices_from_the_command_line_are_named_in_the_summary() {
    let mut h = head(1);
    h.price = Some(price_line(&nexo_core::Pricing {
        input: 0.14,
        output: 0.28,
        cache_read: 0.0028,
        cache_write: 0.0,
        cache_write_1h: 0.0,
        long: None,
    }));
    let s = summary(&h, &grid(1, 1));
    assert!(s.contains("Prices given with --price: $0.14 input on a cache miss, $0.0028 on a cache hit, $0.28 output, per million tokens."), "{s}");
    assert!(!s.contains("Prices unknown"), "{s}");
}

#[test]
fn mixed_settings_and_the_arm_order_are_said_in_the_header() {
    let mut recs = grid(2, 1);
    assert!(!summary(&head(1), &recs).contains("Mixed settings"));
    recs[1].commit = "def5678".into();
    recs[2].temperature = Some(0.7);
    let mut h = head(1);
    h.arm_order = Some("shuffled".into());
    let s = summary(&h, &recs);
    assert!(s.contains("**Mixed settings**: these results come from 3 different setups"), "{s}");
    assert!(s.contains("deepseek-chat @ def5678"), "{s}");
    assert!(s.contains("Arm order: shuffled."), "{s}");
}

#[test]
fn a_different_window_close_on_verified_or_time_limit_is_mixed_settings() {
    let base = grid(2, 1);
    assert!(mixed(&base).is_none());
    let mut windowed = base.clone();
    windowed[1].window = Some(64_000);
    let m = mixed(&windowed).unwrap();
    assert!(
        m.contains("2 different setups") && m.contains("context window 64000") && m.contains("context window default"),
        "{m}"
    );
    let mut closed = base.clone();
    closed[2].close_on_verified = true;
    let m = mixed(&closed).unwrap();
    assert!(m.contains("close on verified on") && m.contains("close on verified off"), "{m}");
    let mut limited = base.clone();
    limited[3].run_timeout_s = Some(600);
    let m = mixed(&limited).unwrap();
    assert!(m.contains("run time limit 600 s") && m.contains("run time limit none"), "{m}");
}

#[test]
fn older_results_without_the_new_settings_still_agree() {
    let old: Record = serde_json::from_str(r#"{"task":"t","arm":"a"}"#).unwrap();
    assert!(!old.close_on_verified && old.run_timeout_s.is_none());
    assert!(mixed(&[old.clone(), old]).is_none());
}

#[test]
fn the_arms_table_counts_budget_stops_the_paired_table_leaves_out() {
    let mut recs = grid(2, 1);
    recs[1].stop = Some(Stop::Budget);
    let s = summary(&head(1), &recs);
    assert!(s.contains("| arm | settings | runs | contaminated | budget stops |"), "{s}");
    let arm_row = |arm: &str| s.lines().find(|l| l.starts_with(&format!("| {arm} | {arm} |"))).unwrap().to_string();
    assert!(arm_row("plain").starts_with("| plain | plain | 2 | 0 | 0 |"), "{s}");
    assert!(arm_row("cur").starts_with("| cur | cur | 2 | 0 | 1 |"), "{s}");
    assert!(s.contains("not in the paired table"), "{s}");
}

#[test]
fn a_file_that_mixes_sealed_and_open_runs_says_so_in_the_header() {
    let mut recs = grid(2, 1);
    assert!(
        !summary(&head(1), &recs).contains("Mixed isolation"),
        "none recorded as sealed: older files read this way"
    );
    for r in &mut recs {
        r.sealed = true;
    }
    assert!(!summary(&head(1), &recs).contains("Mixed isolation"), "all sealed");
    recs[1].sealed = false;
    let s = summary(&head(1), &recs);
    assert!(s.contains("**Mixed isolation**: 3 run(s) ran sealed and 1 are not recorded as sealed"), "{s}");
}

#[test]
fn wall_time_is_compared() {
    let mut recs = grid(1, 1);
    recs[1].wall_s = 30.0;
    let s = summary(&head(1), &recs);
    assert!(s.contains("Δ wall s |"), "{s}");
    assert!(s.contains("| +17.5 (not enough runs) |\n"), "{s}");
}

#[test]
fn the_time_section_shows_wall_time_and_what_the_overlap_saved() {
    let mut recs = grid(1, 1);
    recs[0].wall_ms = 20_000;
    recs[0].tool_serial_ms = 4_000;
    recs[0].tool_overlap_ms = 2_000;
    recs[0].tool_saved_ms = 2_000;
    let s = summary(&head(1), &recs);
    assert!(s.contains("| arm | wall s | tool alone s | tool at once s | saved s |"), "{s}");
    assert!(s.contains("| 20.0 | 4.0 | 2.0 | 2.0 |"), "{s}");
}

#[test]
fn contaminated_runs_are_left_out_of_means_and_deltas_and_listed() {
    let mut dirty = record("a", "cur", 1.0, 0.5);
    dirty.contaminated = true;
    dirty.outside = vec!["/home/x/inventory.rs".into()];
    let recs = [record("a", "plain", 0.0, 0.5), record("a", "cur", 0.5, 0.5), dirty];
    let s = summary(&head(1), &recs);
    assert!(s.contains("| cur | cur | 1 | 1 | 0 | 0/1 | - | - | 50.00% |"), "{s}");
    assert!(s.contains("Left out (contaminated): a cur #0."), "{s}");
    assert!(s.contains("| +50.0 "), "{s}");
    assert!(s.contains("## Contaminated runs") && s.contains("`/home/x/inventory.rs`"), "{s}");
    assert!(s.contains("a (contaminated)"), "{s}");
}

#[test]
fn causal_subset_separates_active_rewrites_from_silent_pairs_and_reports_pass_k() {
    let mut recs = vec![
        record("short", "plain", 1.0, 0.20),
        record("short", "race", 1.0, 0.20),
        record("long", "plain", 1.0, 1.00),
        record("long", "race", 1.0, 0.60),
    ];
    recs[3].rewrites = 3;
    let s = summary(&head(1), &recs);
    assert!(s.contains("## Causal subset & pass^k (vs plain)"), "{s}");
    assert!(
        s.contains("| race | causal (rewrites > 0) | 1 | 100.0% → 100.0% | pass^1: 100.0% → 100.0% | -40.0% |"),
        "{s}"
    );
    assert!(
        s.contains("| race | non-causal (rewrites == 0) | 1 | 100.0% → 100.0% | pass^1: 100.0% → 100.0% | +0.0% |"),
        "{s}"
    );
}

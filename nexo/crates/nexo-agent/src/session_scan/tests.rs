use super::parse::command_head;
use super::parse::field_ts;
use super::*;
use serde_json::json;
use serde_json::Value;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

const T0: i64 = 1_793_000_000; // 2026-10-26, in the afternoon UTC

fn rfc(unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn meta(cwd: &str, model: &str, at: i64) -> Value {
    json!({"type":"meta","id":"s","cwd":cwd,"created":rfc(at),"updated":rfc(at),"provider":"p","model":model,"title":"","messages":0})
}

fn msg(i: usize, at: i64, role: &str, parts: Value) -> Value {
    json!({"type":"message","index":i,"ts":rfc(at),"message":{"role":role,"content":parts}})
}

fn call(id: &str, name: &str, cmd: &str) -> Value {
    json!([{"type":"tool_use","id":id,"name":name,"input":{"command":cmd}}])
}

fn output(id: &str, chars: usize) -> Value {
    json!({"type":"tool_output","call_id":id,"output":{"content":"x".repeat(chars),"is_error":false,"display":{"kind":"plain"}}})
}

fn usage(input: u64, cache_read: u64, cache_write: u64, out: u64, reasoning: u64, cost: f64) -> Value {
    json!({"type":"usage","usage":{"input":input,"output":out,"cache_read":cache_read,"cache_write":cache_write,"reasoning":reasoning},"cost_usd":cost})
}

fn text(s: &str) -> Value {
    json!([{"type":"text","text":s}])
}

fn digest(lines: &[Value]) -> Digest {
    digest_at(lines, 0)
}

fn digest_at(lines: &[Value], offset: i64) -> Digest {
    let body: String = lines.iter().map(|l| l.to_string() + "\n").collect();
    digest_reader("s", Cursor::new(body.into_bytes()), offset)
}

fn today() -> i64 {
    day_of(T0, 0)
}

fn report(ds: Vec<Digest>) -> Report {
    let n = ds.len();
    Report { sessions: ds.into_iter().map(Arc::new).collect(), eligible: n, included: n, parsed: n, today: today() }
}

fn total(d: &Digest) -> Tally {
    let mut t = Tally::default();
    for day in d.days.values() {
        t.add(&day.tally);
    }
    t
}

#[test]
fn totals_are_split_by_the_day_of_the_message_before() {
    let d = digest(&[
        meta("/p", "m", T0 - 86_400),
        msg(0, T0 - 86_400, "user", text("a")),
        usage(100, 900, 0, 50, 10, 0.5),
        msg(1, T0, "user", text("b")),
        usage(200, 800, 0, 20, 0, 0.25),
    ]);
    assert_eq!(d.days.len(), 2);
    let yesterday = &d.days[&(today() - 1)].tally;
    assert_eq!((yesterday.input, yesterday.cache_read, yesterday.reasoning, yesterday.calls), (100, 900, 10, 1));
    assert_eq!(d.days[&today()].tally.cost, 0.25);
    assert_eq!(total(&d).total_input(), 2000);
}

#[test]
fn a_day_is_cut_at_the_local_offset() {
    // 23:30 UTC is already tomorrow two hours east
    let at = today() * 86_400 + 23 * 3600 + 1800;
    let lines = [meta("/p", "m", at), msg(0, at, "user", text("a")), usage(1, 0, 0, 1, 0, 0.1)];
    assert!(digest_at(&lines, 0).days.contains_key(&today()));
    assert!(digest_at(&lines, 2 * 3600).days.contains_key(&(today() + 1)));
    assert!(digest_at(&lines, -3600).days.contains_key(&today()));
}

#[test]
fn long_context_counts_the_calls_over_the_line() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        usage(10_000, 0, 0, 1, 0, 0.1),
        usage(10_000, 150_000, 0, 1, 0, 0.1),
        usage(100, 149_900, 0, 1, 0, 0.1), // exactly the line: not over it
    ]);
    let t = total(&d);
    assert_eq!((t.calls, t.long_calls, t.long_input), (3, 1, 160_000));
    let r = rank(&report(vec![d]), Period::Week);
    let row = r.rows.iter().find(|r| matches!(r.kind, InsightKind::LongContext { .. })).unwrap();
    assert_eq!(row.kind, InsightKind::LongContext { sessions: 1, calls: 1 });
    assert_eq!(row.percent(), 50); // 160k of the 320k sent
}

#[test]
fn a_miss_is_a_big_resend_and_a_rebuild_is_not() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        usage(30_000, 0, 0, 1, 0, 0.1),   // the first call: nothing before it
        usage(500, 29_500, 0, 1, 0, 0.1), // cached
        usage(31_000, 0, 0, 1, 0, 0.1),   // miss: the prompt was sent again
        usage(500, 30_500, 0, 1, 0, 0.1), // cached again
        json!({"type":"reset"}),
        usage(31_000, 0, 0, 1, 0, 0.1), // after a reset: expected
        usage(1_000, 0, 0, 1, 0, 0.1),  // 31k before it, none cached: a miss
    ]);
    let t = total(&d);
    assert_eq!((t.misses, t.resent, t.rebuilds), (2, 32_000, 1));
}

#[test]
fn a_small_prompt_is_never_a_miss() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        usage(5_000, 0, 0, 1, 0, 0.1),
        usage(5_000, 0, 0, 1, 0, 0.1),
        usage(100, 4_900, 0, 1, 0, 0.1),
    ]);
    assert_eq!(total(&d).misses, 0);
}

#[test]
fn a_session_with_no_cache_has_no_misses() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        usage(30_000, 0, 0, 1, 0, 0.1),
        usage(31_000, 0, 0, 1, 0, 0.1),
        usage(32_000, 0, 0, 1, 0, 0.1),
    ]);
    assert_eq!(total(&d).misses, 0, "a provider that reports no cache has nothing to miss");
}

#[test]
fn a_model_switch_is_a_rebuild_not_a_miss() {
    let d = digest(&[
        meta("/p", "a", T0),
        msg(0, T0, "user", text("a")),
        usage(30_000, 0, 10, 1, 0, 0.1),
        json!({"type":"model","provider":"p","model":"b"}),
        usage(30_000, 0, 0, 1, 0, 0.1),
    ]);
    let t = total(&d);
    assert_eq!((t.misses, t.rebuilds), (0, 1));
    let m = &d.days[&today()].models;
    assert_eq!((m["a"].calls, m["b"].calls), (1, 1), "the model in force takes the call");
}

#[test]
fn side_cache_does_not_validate_main_cache_misses() {
    let mut side = usage(100, 30_000, 0, 1, 0, 0.1);
    side["kind"] = json!("sub");
    let d = digest(&[meta("/p", "m", T0), usage(30_000, 0, 0, 1, 0, 0.1), side, usage(31_000, 0, 0, 1, 0, 0.1)]);
    assert_eq!(total(&d).misses, 0);
}

#[test]
fn provider_switch_with_same_model_starts_a_new_cache_segment() {
    let d = digest(&[
        meta("/p", "m", T0),
        usage(500, 29_500, 0, 1, 0, 0.1),
        usage(31_000, 0, 0, 1, 0, 0.1), // real loss in p
        json!({"type":"model","provider":"other","model":"m"}),
        usage(30_000, 0, 0, 1, 0, 0.1),
        usage(31_000, 0, 0, 1, 0, 0.1), // no evidence other reports cache
    ]);
    let t = total(&d);
    assert_eq!((t.misses, t.resent, t.rebuilds), (1, 31_000, 1));
}

#[test]
fn another_model_cannot_validate_an_uncached_segment() {
    let d = digest(&[
        meta("/p", "a", T0),
        usage(30_000, 0, 0, 1, 0, 0.1),
        usage(31_000, 0, 0, 1, 0, 0.1),
        json!({"type":"model","provider":"p","model":"b"}),
        usage(500, 29_500, 0, 1, 0, 0.1),
    ]);
    assert_eq!(total(&d).misses, 0);
}

#[test]
fn tool_output_is_weighted_by_the_calls_that_carried_it() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("run")),
        msg(1, T0, "assistant", call("c1", "bash", "FOO=1 cargo test --all")),
        output("c1", 4_000), // 1000 tokens
        usage(2_000, 0, 0, 1, 0, 0.1),
        usage(2_500, 0, 0, 1, 0, 0.1),
        msg(2, T0, "assistant", call("c2", "read_file", "")),
        output("c2", 400), // 100 tokens
        usage(3_000, 0, 0, 1, 0, 0.1),
    ]);
    let day = &d.days[&today()];
    let bash = &day.tools["bash"];
    assert_eq!((bash.runs, bash.tokens, bash.weighted), (1, 1000, 3000));
    assert_eq!(bash.top.get("cargo test"), Some(&3000), "the variable is left out, two words kept");
    let read = &day.tools["read_file"];
    assert_eq!((read.tokens, read.weighted), (100, 100));
    assert!(read.top.is_empty(), "an empty command is no label");
}

#[test]
fn an_output_line_without_its_text_is_weighted_by_the_length_it_says() {
    let slim = json!({"type":"tool_output","call_id":"c1","output":{"content":"","is_error":false,"display":{"kind":"plain"}},"result_chars":4000});
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "assistant", call("c1", "bash", "cargo test --all")),
        slim, // the text is in the result message: 1000 tokens, as when the line holds it
        usage(2_000, 0, 0, 1, 0, 0.1),
    ]);
    let bash = &d.days[&today()].tools["bash"];
    assert_eq!((bash.runs, bash.tokens, bash.weighted), (1, 1000, 1000));
}

#[test]
fn a_reset_lets_go_of_the_tool_output_and_an_orphan_output_is_ignored() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "assistant", call("c1", "bash", "ls")),
        output("c1", 4_000),
        output("ghost", 4_000), // the message of this call is gone
        json!({"type":"reset"}),
        usage(2_000, 0, 0, 1, 0, 0.1),
    ]);
    let bash = &d.days[&today()].tools["bash"];
    assert_eq!((bash.runs, bash.weighted), (1, 0));
    assert!(!d.days[&today()].tools.contains_key("ghost"));
}

#[test]
fn the_part_of_a_tool_is_a_share_of_the_input() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "assistant", call("c1", "bash", "cargo test")),
        output("c1", 8_000), // 2000 tokens
        usage(4_000, 0, 0, 1, 0, 0.1),
        usage(4_000, 0, 0, 1, 0, 0.1),
    ]);
    let r = rank(&report(vec![d]), Period::Day);
    let row = r.rows.iter().find(|r| matches!(r.kind, InsightKind::ToolOutput { .. })).unwrap();
    assert_eq!(row.kind, InsightKind::ToolOutput { tool: "bash".into(), top: Some("cargo test".into()), runs: 1 });
    assert_eq!(row.percent(), 50); // 4000 weighted of 8000 sent
}

#[test]
fn a_line_that_sums_a_rewritten_file_is_not_a_call() {
    // a rewrite stamps every message with one instant and ends with one summed usage line
    let d = digest(&[
        meta("/p", "m", T0 - 3 * 86_400),
        msg(0, T0, "user", text("a")),
        msg(1, T0, "assistant", text("b")),
        msg(2, T0, "user", text("c")),
        usage(1_000_000, 0, 0, 5, 0, 7.0),
        msg(3, T0 + 5, "assistant", text("d")),
        usage(100, 900, 0, 1, 0, 0.1),
    ]);
    let t = total(&d);
    assert_eq!((t.calls, t.long_calls, t.cost), (1, 0, 7.1));
    assert_eq!(d.days[&(today() - 3)].tally.input, 1_000_000, "on the day the session began");
    let marked = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        json!({"type":"usage","usage":{"input":9,"output":1,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":1.0,"ts":rfc(T0),"kind":"sum"}),
    ]);
    assert_eq!(total(&marked).calls, 0);
    assert_eq!(total(&marked).cost, 1.0);
}

#[test]
fn the_second_call_of_a_live_session_is_a_call() {
    // two messages at one instant before the first usage: still a call
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        msg(1, T0, "assistant", text("b")),
        usage(100, 0, 0, 1, 0, 0.1),
    ]);
    assert_eq!(total(&d).calls, 1);
}

#[test]
fn lines_of_the_new_kind_are_read_and_old_lines_still_are() {
    let d = digest(&[
        meta("/p", "main-model", T0),
        msg(0, T0, "user", text("a")),
        json!({"type":"usage","usage":{"input":100,"output":10,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.2,"ts":rfc(T0),"model":"main-model","kind":"main","held":300}),
        json!({"type":"usage","usage":{"input":50,"output":5,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.1,"ts":rfc(T0),"model":"small","kind":"sub"}),
        usage(10, 0, 0, 1, 0, 0.0), // an old line: no owner
    ]);
    let t = total(&d);
    assert_eq!((t.kinded_cost, t.side_cost), (0.30000000000000004, 0.1));
    assert_eq!((t.held, t.held_base), (300, 100));
    assert_eq!(t.unpriced, 1);
    let m = &d.days[&today()].models;
    assert_eq!(m["small"].calls, 1);
    assert_eq!(m["main-model"].calls, 2, "the old line takes the model in force");
}

#[test]
fn a_cut_last_line_and_unknown_lines_are_skipped() {
    let mut body = String::new();
    for l in [meta("/p", "m", T0), msg(0, T0, "user", text("a")), usage(10, 0, 0, 1, 0, 0.1)] {
        body += &(l.to_string() + "\n");
    }
    body += "{\"type\":\"future\",\"x\":1}\n{\"type\":\"goal\",\"text\":null}\nnot json\n";
    body += "{\"type\":\"usage\",\"usage\":{\"input\":99999";
    let d = digest_reader("s", Cursor::new(body.into_bytes()), 0);
    assert_eq!(total(&d).input, 10);
    assert_eq!(d.cwd, "/p");
}

#[test]
fn bytes_that_are_not_utf8_spoil_only_their_line() {
    let mut body = (meta("/p", "m", T0).to_string() + "\n").into_bytes();
    body.extend_from_slice(b"{\"type\":\"title\",\"title\":\"bad \xff\xfe\"}\n");
    body.extend_from_slice((usage(10, 0, 0, 1, 0, 0.1).to_string() + "\n").as_bytes());
    let d = digest_reader("s", Cursor::new(body), 0);
    assert_eq!(total(&d).input, 10);
}

#[test]
fn rows_under_a_tenth_are_dropped_and_the_rest_ranked() {
    // 5% long context, 30% misses
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        usage(30_000, 0, 5, 100, 60, 0.1),
        usage(500, 29_500, 0, 100, 60, 0.1),
        usage(30_000, 0, 0, 100, 60, 0.1),
    ]);
    let r = rank(&report(vec![d]), Period::Day);
    let kinds: Vec<&str> = r
        .rows
        .iter()
        .map(|r| match r.kind {
            InsightKind::CacheMisses { .. } => "misses",
            InsightKind::Reasoning { .. } => "reasoning",
            InsightKind::LongContext { .. } => "long",
            _ => "other",
        })
        .collect();
    // reasoning is 60% of the output, misses a third of the input
    assert_eq!(kinds, ["reasoning", "misses"]);
    assert!(r.rows[0].share > r.rows[1].share);
    assert!(r.rows.iter().all(|r| r.share >= MIN_SHARE));
}

#[test]
fn at_most_six_rows() {
    let mut lines =
        vec![meta("/a", "m1", T0), msg(0, T0, "assistant", call("c1", "bash", "cargo test")), output("c1", 40_000)];
    lines.push(msg(1, T0, "assistant", call("c2", "read_file", "")));
    lines.push(output("c2", 40_000));
    lines.push(json!({"type":"usage","usage":{"input":200000,"output":100,"cache_read":0,"cache_write":10,"reasoning":90},"cost_usd":1.0,"ts":rfc(T0),"model":"m1","kind":"sub","held":100000}));
    lines.push(usage(40_000, 0, 0, 100, 90, 1.0));
    lines.push(json!({"type":"usage","usage":{"input":200000,"output":100,"cache_read":0,"cache_write":0,"reasoning":90},"cost_usd":3.0,"ts":rfc(T0),"model":"m2","kind":"main","held":100000}));
    let mut b = digest(&lines);
    b.cwd = "/b".into();
    let a = digest(&lines[..3]);
    let r = rank(&report(vec![digest(&lines), b, a]), Period::Day);
    assert!(r.rows.len() <= MAX_ROWS);
    assert!(r.rows.windows(2).all(|w| w[0].share >= w[1].share));
}

#[test]
fn model_and_project_rows_need_two_to_compare() {
    let one = |cwd: &str, model: &str, cost: f64| {
        let mut d = digest(&[meta(cwd, model, T0), msg(0, T0, "user", text("a")), usage(100, 0, 0, 1, 0, cost)]);
        d.cwd = cwd.into();
        d
    };
    let alone = rank(&report(vec![one("/a", "m1", 1.0)]), Period::Day);
    assert!(!alone.rows.iter().any(|r| matches!(r.kind, InsightKind::Model { .. } | InsightKind::Project { .. })));
    let two = rank(&report(vec![one("/a", "m1", 4.0), one("/b", "m2", 1.0)]), Period::Day);
    let model = two.rows.iter().find(|r| matches!(r.kind, InsightKind::Model { .. })).unwrap();
    assert_eq!(model.kind, InsightKind::Model { model: "m1".into(), cost: 4.0, dearer: true });
    assert_eq!(model.percent(), 80);
    let project = two.rows.iter().find(|r| matches!(r.kind, InsightKind::Project { .. })).unwrap();
    assert_eq!(project.kind, InsightKind::Project { cwd: "/a".into(), cost: 4.0 });
    // 55% is not enough to call a model out? it is (half or more); 45% is not
    let even = rank(&report(vec![one("/a", "m1", 2.0), one("/b", "m2", 2.5), one("/c", "m3", 2.4)]), Period::Day);
    assert!(!even.rows.iter().any(|r| matches!(r.kind, InsightKind::Model { .. })));
}

#[test]
fn the_phase_two_rows_are_absent_without_the_new_fields() {
    let d = digest(&[meta("/p", "m", T0), msg(0, T0, "user", text("a")), usage(100, 0, 0, 1, 0, 1.0)]);
    let r = rank(&report(vec![d]), Period::Day);
    assert!(!r
        .rows
        .iter()
        .any(|r| matches!(r.kind, InsightKind::SideCalls { .. } | InsightKind::CuratorLeftOut { .. })));
}

#[test]
fn side_calls_and_the_curator_have_their_rows() {
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "user", text("a")),
        json!({"type":"usage","usage":{"input":1000,"output":1,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.6,"ts":rfc(T0),"kind":"main","held":3000}),
        json!({"type":"usage","usage":{"input":10,"output":1,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.4,"ts":rfc(T0),"kind":"sub"}),
    ]);
    let r = rank(&report(vec![d]), Period::Day);
    let side = r.rows.iter().find(|r| matches!(r.kind, InsightKind::SideCalls { .. })).unwrap();
    assert_eq!(side.percent(), 40);
    let cur = r.rows.iter().find(|r| matches!(r.kind, InsightKind::CuratorLeftOut { .. })).unwrap();
    assert_eq!(cur.kind, InsightKind::CuratorLeftOut { tokens: 3000 });
    assert_eq!(cur.percent(), 75); // 3000 of the 4000 the history would have sent
}

#[test]
fn the_period_picks_its_days() {
    let d = digest(&[
        meta("/p", "m", T0 - 10 * 86_400),
        msg(0, T0 - 10 * 86_400, "user", text("a")),
        usage(100, 0, 0, 1, 0, 1.0),
        msg(1, T0 - 3 * 86_400, "user", text("a")),
        usage(100, 0, 0, 1, 0, 2.0),
        msg(2, T0, "user", text("a")),
        usage(100, 0, 0, 1, 0, 4.0),
    ]);
    let r = report(vec![d]);
    assert_eq!(rank(&r, Period::Day).totals.cost, 4.0);
    assert_eq!(rank(&r, Period::Week).totals.cost, 6.0);
    assert_eq!(rank(&r, Period::Month).totals.cost, 7.0);
    assert_eq!(rank(&report(vec![]), Period::Week), Insights::default());
}

#[test]
fn the_biggest_sessions_are_three_by_cost() {
    let mk = |id: &str, cwd: &str, cost: f64, read: u64| {
        let mut d = digest(&[meta(cwd, "m", T0), msg(0, T0, "user", text("a")), usage(100, read, 0, 1, 0, cost)]);
        d.id = id.into();
        d.cwd = cwd.into();
        d
    };
    let r = rank(
        &report(vec![
            mk("a", "/w/one", 1.0, 0),
            mk("b", "", 5.0, 900),
            mk("c", "/w/three/", 3.0, 0),
            mk("d", "/w/four", 2.0, 0),
        ]),
        Period::Day,
    );
    let got: Vec<(&str, &str, &str)> =
        r.top.iter().map(|s| (s.id.as_str(), s.project.as_str(), s.when.as_str())).collect();
    assert_eq!(
        got,
        [("b", "session", "today"), ("c", "three", "today"), ("d", "four", "today")],
        "a session is named by its folder, never by what was typed"
    );
    assert_eq!(r.top[0].cache_hit, Some(90));
    assert_eq!(r.sessions, 4);
}

// --- the directory -------------------------------------------------------------------

fn write(dir: &Path, name: &str, lines: &[Value]) -> PathBuf {
    let p = dir.join(name);
    let body: String = lines.iter().map(|l| l.to_string() + "\n").collect();
    std::fs::write(&p, body).unwrap();
    p
}

fn simple(cost: f64) -> Vec<Value> {
    vec![meta("/p", "m", T0), msg(0, T0, "user", text("a")), usage(100, 0, 0, 1, 0, cost)]
}

fn now_of(dir: &Path) -> i64 {
    let m = std::fs::metadata(dir).unwrap().modified().unwrap();
    m.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

#[test]
fn the_cache_parses_only_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.jsonl", &simple(1.0));
    let b = write(dir.path(), "b.jsonl", &simple(2.0));
    let now = now_of(dir.path());
    let mut cache = Cache::default();
    let first = scan(dir.path(), now, 0, &mut cache).unwrap();
    assert_eq!((first.included, first.parsed), (2, 2));
    let again = scan(dir.path(), now, 0, &mut cache).unwrap();
    assert_eq!((again.included, again.parsed), (2, 0), "unchanged files are not read");
    // a file that grew is read again, whole
    let mut grown = simple(2.0);
    grown.push(usage(50, 0, 0, 1, 0, 0.5));
    write(dir.path(), "b.jsonl", &grown);
    assert!(std::fs::metadata(&b).unwrap().len() > 0);
    let third = scan(dir.path(), now, 0, &mut cache).unwrap();
    assert_eq!(third.parsed, 1);
    assert_eq!(third.sessions.iter().map(|d| total(d).calls).sum::<u64>(), 3);
    // another offset cuts the days elsewhere: nothing is reused
    assert_eq!(scan(dir.path(), now, 3600, &mut cache).unwrap().parsed, 2);
}

#[test]
fn only_session_files_at_the_top_are_read() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.jsonl", &simple(1.0));
    write(dir.path(), "a.jsonl.lock", &simple(1.0));
    write(dir.path(), "a.jsonl.123.tmp", &simple(1.0));
    write(dir.path(), "notes.txt", &simple(1.0));
    std::fs::create_dir(dir.path().join("trash")).unwrap();
    write(&dir.path().join("trash"), "gone.jsonl", &simple(1.0));
    let r = scan(dir.path(), now_of(dir.path()), 0, &mut Cache::default()).unwrap();
    assert_eq!((r.eligible, r.included), (1, 1));
    assert_eq!(r.sessions[0].id, "a");
}

#[test]
fn the_caps_leave_a_note() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..5 {
        write(dir.path(), &format!("s{i}.jsonl"), &simple(1.0));
    }
    let big = dir.path().join("big.jsonl");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(MAX_FILE + 1).unwrap();
    let r = scan(dir.path(), now_of(dir.path()), 0, &mut Cache::default()).unwrap();
    assert_eq!((r.eligible, r.included), (6, 5), "a file over the size cap is not read");
    assert_eq!(r.partial().as_deref(), Some("partial: 5 of 6 sessions"));
    let ok = Report { eligible: 3, included: 3, ..Report::default() };
    assert_eq!(ok.partial(), None);
}

#[test]
fn old_files_are_not_opened_and_a_missing_directory_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.jsonl", &simple(1.0));
    let far = now_of(dir.path()) + (KEEP_DAYS + 1) * 86_400;
    let r = scan(dir.path(), far, 0, &mut Cache::default()).unwrap();
    assert_eq!((r.eligible, r.parsed), (0, 0));
    let none = scan(&dir.path().join("nothing-here"), far, 0, &mut Cache::default()).unwrap();
    assert!(none.sessions.is_empty());
    assert_eq!(none.today, day_of(far, 0));
}

#[test]
fn a_directory_that_cannot_be_read_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "a.jsonl", &simple(1.0));
    let err = scan(&file, 0, 0, &mut Cache::default()).unwrap_err();
    assert!(err.starts_with("cannot read"), "{err}");
}

#[test]
fn periods_have_keys() {
    assert_eq!(Period::from_key('w'), Some(Period::Week));
    assert_eq!(Period::from_key('x'), None);
    assert_eq!(Period::ALL.map(|p| p.days()), [1, 7, 30]);
}

#[test]
fn a_command_label_is_the_program_and_a_verb_never_an_argument() {
    assert_eq!(command_head("cargo test --all").as_deref(), Some("cargo test"));
    assert_eq!(command_head("A=1 B=2 ls -la /x").as_deref(), Some("ls"));
    assert_eq!(command_head("sudo -u root cargo build").as_deref(), None);
    assert_eq!(command_head("sudo cargo build").as_deref(), Some("cargo build"));
    assert_eq!(command_head("curl --token=abc https://x").as_deref(), Some("curl"));
    assert_eq!(command_head("mysql -pSecret db").as_deref(), Some("mysql"));
    assert_eq!(command_head("echo hunter2").as_deref(), Some("echo"));
    assert_eq!(command_head("git Secret-Branch").as_deref(), Some("git"), "a verb is lower case");
    assert_eq!(command_head("git commit -m 'x'").as_deref(), Some("git commit"));
    assert_eq!(command_head("/usr/bin/ssh user@host").as_deref(), Some("ssh"));
    assert_eq!(command_head("   ").as_deref(), None);
    assert_eq!(command_head("$TOKEN run").as_deref(), None);
    assert_eq!(command_head(&"z".repeat(60)).as_deref(), None);
}

#[test]
fn a_message_with_wide_characters_at_the_cut_is_read() {
    // the time is read from the head of the line: that head may end inside a character
    for pad in 0..4 {
        let words = "あ".repeat(60) + &"x".repeat(pad);
        let d = digest(&[
            meta("/p", "m", T0),
            msg(0, T0, "user", text(&words)),
            msg(1, T0, "user", json!([{"type":"text","text":"é".repeat(80)}])),
            usage(10, 0, 0, 1, 0, 0.1),
        ]);
        assert_eq!(total(&d).calls, 1);
    }
    let line = format!("{{\"type\":\"message\",\"x\":\"{}\"}}", "é".repeat(100));
    assert_eq!(field_ts(&line), None);
}

#[test]
fn a_summed_line_is_not_in_the_base_of_the_shares() {
    // a million tokens and 9 dollars summed from before; then two calls on two models
    let d = digest(&[
        meta("/p", "m1", T0),
        msg(0, T0, "user", text("a")),
        msg(1, T0, "assistant", text("b")),
        msg(2, T0, "user", text("c")),
        json!({"type":"usage","usage":{"input":1_000_000,"output":5,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":9.0,"ts":rfc(T0),"kind":"sum"}),
        json!({"type":"usage","usage":{"input":200_000,"output":5,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.6,"ts":rfc(T0),"model":"m1","kind":"main"}),
        json!({"type":"usage","usage":{"input":1_000,"output":5,"cache_read":0,"cache_write":0,"reasoning":0},"cost_usd":0.2,"ts":rfc(T0),"model":"m2","kind":"main"}),
    ]);
    let r = rank(&report(vec![d]), Period::Day);
    assert_eq!((r.totals.summed_input, r.totals.summed_cost), (1_000_000, 9.0));
    let long = r.rows.iter().find(|r| matches!(r.kind, InsightKind::LongContext { .. })).unwrap();
    assert_eq!(long.percent(), 100, "200k of the 201k that were read, not of 1.2M");
    let model = r.rows.iter().find(|r| matches!(r.kind, InsightKind::Model { .. })).unwrap();
    assert_eq!(model.percent(), 75, "0.6 of the 0.8 that were told apart, not of 9.8");
}

#[test]
fn tool_output_cannot_weigh_more_than_the_call_that_carried_it() {
    // the estimate says 10k tokens; the call sent 2k
    let d = digest(&[
        meta("/p", "m", T0),
        msg(0, T0, "assistant", call("c1", "bash", "cargo test")),
        output("c1", 40_000),
        usage(2_000, 0, 0, 1, 0, 0.1),
    ]);
    assert_eq!(d.days[&today()].tools["bash"].weighted, 2_000);
    let r = rank(&report(vec![d]), Period::Day);
    let row = r.rows.iter().find(|r| matches!(r.kind, InsightKind::ToolOutput { .. })).unwrap();
    assert_eq!(row.percent(), 100);
}

#[test]
fn a_cheaper_model_is_advice_only_for_a_dearer_one() {
    let one = |cwd: &str, model: &str, calls: usize, cost: f64| {
        let mut lines = vec![meta(cwd, model, T0), msg(0, T0, "user", text("a"))];
        for _ in 0..calls {
            lines.push(usage(100, 0, 0, 1, 0, cost / calls as f64));
        }
        let mut d = digest(&lines);
        d.cwd = cwd.into();
        d
    };
    let dearer = |a: (usize, f64), b: (usize, f64)| {
        let r = rank(&report(vec![one("/a", "m1", a.0, a.1), one("/b", "m2", b.0, b.1)]), Period::Day);
        match r.rows.iter().find_map(|r| match &r.kind {
            InsightKind::Model { dearer, .. } => Some(*dearer),
            _ => None,
        }) {
            Some(d) => d,
            None => panic!("no model row"),
        }
    };
    assert!(dearer((2, 4.0), (10, 1.0)), "2.00 a call against 0.10");
    assert!(!dearer((20, 4.0), (1, 1.0)), "0.20 a call against 1.00: it is the cheap one doing the work");
}

#[test]
fn a_session_is_named_by_its_folder_and_the_day_it_was_last_used() {
    assert_eq!(folder_name("/home/me/code/nexo"), "nexo");
    assert_eq!(folder_name("/home/me/code/nexo/"), "nexo");
    assert_eq!(folder_name("C:\\work\\api"), "api");
    assert_eq!(folder_name(""), "session");
    assert_eq!(folder_name("/"), "session");
    let t = today();
    assert_eq!(day_label(t, t), "today");
    assert_eq!(day_label(t - 1, t), "yesterday");
    // T0 is 2026-10-26
    assert_eq!(day_label(t - 3, t), "Oct 23");
    assert_eq!(day_label(t + 7, t + 20), "Nov 2");
}

#[test]
fn the_history_changes_the_server_lists_are_summed_over_the_calls() {
    let mut a = usage(100, 900, 0, 50, 10, 0.5);
    a["usage"]["transformations"] = json!(3);
    let mut b = usage(100, 900, 0, 50, 10, 0.5);
    b["usage"]["transformations"] = json!(2);
    // a line from before the field existed counts none
    let d = digest(&[meta("/p", "m", T0), msg(0, T0, "user", text("a")), a, b, usage(1, 1, 0, 1, 0, 0.1)]);
    assert_eq!(total(&d).transformations, 5);
}

#[test]
fn a_compacted_session_keeps_its_calls_and_its_split_by_model() {
    use crate::session::{Session, UsageKind, UsageMeta};
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::create_in(dir.path(), Path::new("/p"), "mock", "big").unwrap();
    s.append(&nexo_core::message::Message::user("a")).unwrap();
    let main = |model: &str| UsageMeta {
        model: Some(model.into()),
        kind: Some(UsageKind::Main),
        held: None,
        fallback: None,
        fitted: None,
        estimated_input: None,
        tok_ratio: None,
    };
    let one = nexo_core::stream::Usage { input: 100, output: 10, ..Default::default() };
    s.record_usage_meta(one, 0.5, main("big")).unwrap();
    s.record_usage_meta(one, 0.5, main("big")).unwrap();
    s.record_usage_meta(one, 0.1, main("small")).unwrap();
    s.reset_with(&[nexo_core::message::Message::user("[summary]")]).unwrap();
    s.record_usage_meta(one, 0.5, main("big")).unwrap();
    let d = digest_reader("s", Cursor::new(std::fs::read(s.path()).unwrap()), 0);
    let t = total(&d);
    // the three calls before the compaction are calls, not one sum
    assert_eq!((t.calls, t.summed_input), (4, 0));
    let models: Vec<(String, u64)> =
        d.days.values().flat_map(|day| day.models.iter().map(|(m, t)| (m.clone(), t.calls))).collect();
    assert_eq!(models.iter().filter(|(m, _)| m == "big").map(|(_, c)| c).sum::<u64>(), 3);
    assert_eq!(models.iter().filter(|(m, _)| m == "small").map(|(_, c)| c).sum::<u64>(), 1);
}

#[test]
fn usage_providers_keep_known_costs_independent_of_coverage() {
    let call =
        |cost| json!({"type":"usage","kind":"main","model":"m","usage":{"input":1},"cost_usd":cost,"ts":rfc(T0)});
    let known = digest(&[meta("", "m", T0), call(0.5), call(0.75)]);
    let mut r = report(vec![known]);
    assert_eq!(ProviderSpend::of(&r).get("p"), [Some(1.25); 2]);
    r.eligible += 1;
    let partial = [Some(ProviderCost { usd: 1.25, partial: true }); 2];
    let spend = ProviderSpend::of(&r);
    assert_eq!(spend.get("p"), [None; 2]);
    assert_eq!(spend.recorded("p"), partial);

    for gap in [
        call(0.0),
        json!({"type":"usage","kind":"main","model":"m","usage":{"reasoning":1},"ts":rfc(T0)}),
        json!({"type":"usage","kind":"main","model":"other","cost_usd":2.0,"ts":rfc(T0)}),
        json!({"type":"usage","kind":"suggest","cost_usd":2.0,"ts":rfc(T0)}),
        json!({"type":"usage","kind":"sub","model":"m","cost_usd":2.0,"ts":rfc(T0)}),
        json!({"type":"usage","kind":"sum","model":"m","cost_usd":2.0,"ts":rfc(T0)}),
        json!({"type":"usage","kind":"main","model":"m","cost_usd":2.0}),
    ] {
        let d = digest(&[meta("", "m", T0), call(0.5), gap.clone(), call(0.75)]);
        let spend = ProviderSpend::of(&report(vec![d]));
        assert_eq!(spend.get("p"), [None; 2], "{gap}");
        assert_eq!(spend.recorded("p"), partial);
        assert_eq!(spend.recorded(""), [None; 2]);
    }
}

#[test]
fn a_rewrite_cannot_move_earlier_charges_to_the_last_provider() {
    // The header now names the second provider. Only the calls after the switch are attributable.
    let mut header = meta("", "shared", T0);
    header["updated"] = json!(rfc(T0 + 60));
    let call = |cost| json!({"type":"usage","kind":"main","model":"shared","cost_usd":cost,"ts":rfc(T0)});
    let switch = json!({"type":"model","provider":"p","model":"shared"});
    for messages in [0, 1] {
        header["messages"] = json!(messages);
        let d = digest(&[header.clone(), call(4.0), switch.clone(), call(0.5)]);
        let spend = ProviderSpend::of(&report(vec![d]));
        assert_eq!(spend.recorded("p"), [Some(ProviderCost { usd: 0.5, partial: true }); 2]);
    }
}

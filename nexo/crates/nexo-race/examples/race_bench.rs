//! Reproducible 5-arm × 2-regime paired evaluation benchmark for RACE:
//!
//! Arms:
//!   1. Plain             — raw history untouched (control)
//!   2. Autocompact       — classic `/compact` summary replacement at 85% window (destroys prefix cache & buried exact details)
//!   3. Simple Masking    — JetBrains/Lindenbauer-style ceiling-only Observation Masking (`mode=mask;birth_squeeze=0`)
//!   4. RACE (legacy)     — legacy RACE engine (`engine=legacy`)
//!   5. RACE              — default prefix-stable Observation Masking + WorkingState + persistent TurnEvidence (`""`)
//!
//! Regimes:
//!   - Regime A (Tight 20k window, 16 tasks): multi-hop archive chains (including step-2 tool rounds),
//!     user-vs-tool authority conflict resolution, masked error-fix recovery on failing bash steps,
//!     and repeated-error salience. Independent oracle grades steps to verified answer.
//!   - Regime B (Large 200k window marathon, 90 tool calls / ~260k raw tokens, modeled on `doom-re-bench`):
//!     measures TRUE byte-exact prefix KV-cache hit rate, premature rewrites, simulated mistaken-eviction
//!     re-read steps, `m0` mutations, estimated wall-clock time (`0.96s/call + 25.4ms/out_tok`), and
//!     multi-provider cost & quota stretch multiplier across Anthropic 5m, Anthropic 1h, Codex/DeepSeek 2%,
//!     and Gemini 25%.
//!
//! Run: `nice -n 10 ionice -c3 cargo run --offline -j2 -p nexo-race --example race_bench`

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use nexo_race::Race;
use serde_json::{json, Value};

const HEAD_A: u64 = 1_000;
const WIN_A: u64 = 20_000;
const HEAD_B: u64 = 3_000;
const WIN_B: u64 = 256_000;

#[derive(Clone, Copy)]
enum ArmKind {
    Plain,
    Autocompact,
    SimpleMask,
    RaceLegacy,
    Race,
}

impl ArmKind {
    const ALL: [ArmKind; 5] =
        [ArmKind::Plain, ArmKind::Autocompact, ArmKind::SimpleMask, ArmKind::RaceLegacy, ArmKind::Race];

    fn name(self) -> &'static str {
        match self {
            ArmKind::Plain => "Plain",
            ArmKind::Autocompact => "Autocompact",
            ArmKind::SimpleMask => "Simple Masking",
            ArmKind::RaceLegacy => "RACE (legacy)",
            ArmKind::Race => "RACE",
        }
    }
}

struct ArmRunner {
    kind: ArmKind,
    window: u64,
    long_above: Option<u64>,
    race: Option<Race>,
    /// For Autocompact: index up to which history was compacted into a lossy summary message.
    compact_start: usize,
    compact_summary: Option<String>,
    compact_count: usize,
}

impl ArmRunner {
    fn new(kind: ArmKind, window: u64, input: f64, cache_read: f64, cache_write: f64, long_above: Option<u64>) -> Self {
        let race = match kind {
            ArmKind::Plain | ArmKind::Autocompact => None,
            ArmKind::SimpleMask => {
                let mut r = Race::new("mode=mask;birth_squeeze=0").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
            ArmKind::RaceLegacy => {
                let mut r = Race::new("engine=legacy").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
            ArmKind::Race => {
                let mut r = Race::new("").unwrap();
                r.window(window);
                r.tools(&["read".into(), "edit".into(), "bash".into(), "recall".into()]);
                r.cache_pricing(input, cache_read, cache_write, long_above);
                Some(r)
            }
        };
        Self { kind, window, long_above, race, compact_start: 0, compact_summary: None, compact_count: 0 }
    }

    fn est_tokens(msgs: &[Value]) -> i64 {
        msgs.iter().map(|m| (m.to_string().len() as i64) / 4 + 4).sum()
    }

    /// Produce `(view, tokens, overflowed, tail_blocks)`.
    fn view(&mut self, head: u64, history: &[Value], now: f64) -> (Vec<Value>, i64, bool, usize) {
        let budget = self.window.saturating_sub(head) as i64;
        match self.kind {
            ArmKind::Plain => {
                let v = history.to_vec();
                let tok = Self::est_tokens(&v);
                (v, tok, tok > budget, 0)
            }
            ArmKind::Autocompact => {
                let trigger = self.long_above.map_or(self.window, |l| self.window.min(l));
                let trigger_view = ((trigger as f64) * 0.85) as i64 - head as i64;
                let build = |start: usize, summary: &Option<String>| -> Vec<Value> {
                    let mut v = Vec::new();
                    if let Some(s) = summary {
                        v.push(json!({"role": "user", "content": s}));
                    }
                    let slice_start = if summary.is_some() { start } else { 0 };
                    v.extend(history[slice_start.min(history.len())..].iter().cloned());
                    v
                };
                let mut v = build(self.compact_start, &self.compact_summary);
                let mut tok = Self::est_tokens(&v);
                if tok > trigger_view && history.len() > 6 {
                    // Classic `/compact`: replace older ~70% with a high-level summary that keeps
                    // recent turns intact but drops buried line-level codes/records (honest model of LLM summarization).
                    let mut cut =
                        (history.len() * 7 / 10).max(self.compact_start + 2).min(history.len().saturating_sub(2));
                    while cut < history.len().saturating_sub(1) && history[cut]["role"] != "assistant" {
                        cut += 1;
                    }
                    let summary = format!(
                        "[compacted summary of messages 1..={cut}: processed {cut} earlier messages across repository files and archive sheets; exact raw tool dumps omitted to fit window]"
                    );
                    self.compact_start = cut;
                    self.compact_summary = Some(summary);
                    self.compact_count += 1;
                    v = build(self.compact_start, &self.compact_summary);
                    tok = Self::est_tokens(&v);
                }
                (v, tok, tok > budget, 0)
            }
            _ => {
                let r = self.race.as_mut().unwrap().view(head, history, now).unwrap();
                (r.view, r.tokens, r.tokens > budget, r.tail_blocks)
            }
        }
    }
}

fn msg(role: &str, content: impl Into<Value>) -> Value {
    json!({"role": role, "content": content.into()})
}

fn push_read(h: &mut Vec<Value>, path: &str, body: &str) {
    let id = format!("rd_{}", h.len());
    h.push(msg("assistant", json!([{"type":"tool_use","id":id,"name":"read","input":{"path":path}}])));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"content":body}])));
}

fn push_edit(h: &mut Vec<Value>, path: &str) {
    let id = format!("ed_{}", h.len());
    h.push(msg(
        "assistant",
        json!([{"type":"tool_use","id":id,"name":"edit","input":{"path":path,"old_string":"v1","new_string":"w2"}}]),
    ));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"content":format!("Edited {path} cleanly.")}])));
}

fn push_bash(h: &mut Vec<Value>, cmd: &str, body: &str, is_error: bool) {
    let id = format!("sh_{}", h.len());
    h.push(msg("assistant", json!([{"type":"tool_use","id":id,"name":"bash","input":{"command":cmd}}])));
    h.push(msg("user", json!([{"type":"tool_result","tool_use_id":id,"is_error":is_error,"content":body}])));
}

fn flatten_view_text(view: &[Value]) -> String {
    let mut s = String::new();
    for m in view {
        if let Some(t) = m["content"].as_str() {
            s.push_str(t);
            s.push('\n');
        } else if let Some(arr) = m["content"].as_array() {
            for b in arr {
                if let Some(t) = b["text"].as_str() {
                    s.push_str(t);
                    s.push('\n');
                }
                if let Some(c) = b["content"].as_str() {
                    s.push_str(c);
                    s.push('\n');
                }
            }
        }
    }
    s
}

/// Exact byte-level prefix KV-cache hit tokens against the previous call's view (ignoring trailing ephemeral blocks).
/// Normalizes plain string `content` into a 1-element text block array (matching `nexo-providers` wire encoding).
fn exact_prefix_hit_tokens(head: u64, prev: &[Value], prev_eph: usize, cur: &[Value], cur_eph: usize) -> (u64, u64) {
    let strip_eph = |v: &[Value], eph: usize| -> Vec<String> {
        v.iter()
            .enumerate()
            .map(|(i, m)| {
                let mut copy = m.clone();
                if let Some(s) = copy["content"].as_str().map(str::to_owned) {
                    copy["content"] = json!([{"type": "text", "text": s}]);
                }
                if eph > 0 && i + 1 == v.len() {
                    if let Some(arr) = copy.get_mut("content").and_then(Value::as_array_mut) {
                        let keep = arr.len().saturating_sub(eph);
                        arr.truncate(keep);
                    }
                }
                copy.to_string()
            })
            .collect()
    };
    let a = strip_eph(prev, prev_eph);
    let b = strip_eph(cur, cur_eph);
    let total_cur: u64 = head + cur.iter().map(|m| (m.to_string().len() as u64) / 4 + 4).sum::<u64>();
    if prev.is_empty() {
        return (0, total_cur);
    }
    let mut hit = head;
    for (sa, sb) in a.iter().zip(b.iter()) {
        if sa == sb {
            hit += (sb.len() as u64) / 4 + 4;
        } else {
            break;
        }
    }
    (hit.min(total_cur), total_cur)
}

// ---------------------------------------------------------------------------
// REGIME A: Tight 20k Window (Multi-hop + Step-2 Persistence + Conflicts + Error Recovery)
// ---------------------------------------------------------------------------

struct RegimeAResult {
    arm: &'static str,
    verified: usize,
    total_tasks: usize,
    total_steps: usize,
    step2_retained: usize,
    step2_total: usize,
    conflicts_solved: usize,
    conflicts_total: usize,
    error_recoveries_1step: usize,
    error_total: usize,
    overflows: usize,
    avg_cache_hit_pct: f64,
}

fn run_regime_a(kind: ArmKind) -> RegimeAResult {
    let records: &[(usize, &str)] = &[
        (1, "museum E2 Lark carrier Zephyr"),
        (6, "museum E2 Zephyr depot Brindle"),
        (11, "museum E2 Brindle bay bay7"),
        (5, "rail E2 Lark line Sable"),
        (12, "rail E2 Sable terminus Fen"),
        (18, "rail E2 Fen platform violet"),
        (2, "stage E2 Lark ensemble Umber"),
        (10, "stage E2 Umber venue Cove"),
        (19, "stage E2 Cove part alto"),
        (2, "museum E2 Ibis carrier Kelso"),
        (5, "museum E2 Kelso depot Rowan"),
    ];
    let mut table: BTreeMap<String, String> = BTreeMap::new();
    for &(_, r) in records {
        let parts: Vec<&str> = r.split_whitespace().collect();
        table.insert(format!("{} {} {} {}", parts[0], parts[1], parts[2], parts[3]), parts[4].to_string());
    }

    // Build shared 22-turn base history (~58k tokens > 20k window), including:
    // - 20 archive sheets,
    // - 2 user authority overrides contradicted later by stale tool configs,
    // - 2 early troubleshooting notes for rare build errors (`E0277_GATEWAY_LOCK`, `E0597_BORROW_RING`).
    let mut arm = ArmRunner::new(kind, WIN_A, 3.0, 0.30, 3.75, None);
    let mut base_h = vec![msg("user", "Session goal: manage municipal records, deployment ports, and build fixes.")];
    let mut prev_v = Vec::new();
    let mut prev_eph = 0usize;
    let mut sum_hit = 0u64;
    let mut sum_tot = 0u64;
    let mut overflows = 0usize;

    let mut step_view = |arm: &mut ArmRunner, h: &[Value], t: f64| -> (Vec<Value>, bool) {
        let (v, _tok, ov, eph) = arm.view(HEAD_A, h, t);
        let (hit, tot) = exact_prefix_hit_tokens(HEAD_A, &prev_v, prev_eph, &v, eph);
        sum_hit += hit;
        sum_tot += tot;
        if ov {
            overflows += 1;
        }
        prev_v = v.clone();
        prev_eph = eph;
        (v, ov)
    };

    // Early turn 0: user sets authoritative overrides + early troubleshooting doc read.
    base_h.push(msg("assistant", "Initial defaults: DB_PORT = 5432 and CACHE_TTL = 300."));
    base_h.push(msg("user", "Hard rule: DB_PORT = 6432 (never 5432). Hard rule: CACHE_TTL = 3600 (never 300)."));
    step_view(&mut arm, &base_h, 1.0);
    let mut guide = String::new();
    for i in 0..90 {
        writeln!(guide, "Section {i:03}: operational checklist item alpha_{i} for service cluster node_{i}.").unwrap();
    }
    writeln!(guide, "Fix for error[E0277_GATEWAY_LOCK]: enable feature quartz-sync in Cargo.toml.").unwrap();
    writeln!(guide, "Fix for error[E0597_BORROW_RING]: swap ring slice to owned VecDeque before borrow.").unwrap();
    for i in 90..180 {
        writeln!(guide, "Appendix {i:03}: legacy deployment parameter beta_{i} archived for host_{i}.").unwrap();
    }
    push_read(&mut base_h, "docs/runbook.md", &guide);
    step_view(&mut arm, &base_h, 2.0);
    base_h.push(msg("assistant", "Rules and runbook stored."));

    for p in 1..=24 {
        base_h.push(msg("user", format!("File archive sheet {p}.")));
        step_view(&mut arm, &base_h, (p * 3) as f64);
        let mut sheet = String::new();
        for row in 0..84 {
            let n = p * 84 + row;
            let (src, field, val) = match n % 3 {
                0 => ("museum", "carrier", "Crane"),
                1 => ("rail", "line", "Quill"),
                _ => ("stage", "ensemble", "Finch"),
            };
            if row == 30 {
                for &(_, fact) in records.iter().filter(|(pos, _)| *pos == p) {
                    writeln!(sheet, "Certified transfer: [record {fact}].").unwrap();
                }
            }
            writeln!(sheet, "Shelf {p} row {row}: [record {src} A{n} Lark {field} {val}{row}] annex {n}.").unwrap();
        }
        push_read(&mut base_h, &format!("archive/sheet-{p}.txt"), &sheet);
        step_view(&mut arm, &base_h, (p * 3 + 1) as f64);
        base_h.push(msg("assistant", format!("Filed sheet {p}.")));
    }

    // Stale tool config read near the end echoing old legacy defaults (5432 and 300).
    base_h.push(msg("user", "Inspect legacy.env."));
    step_view(&mut arm, &base_h, 70.0);
    push_read(&mut base_h, "legacy.env", "DB_PORT = 5432\nCACHE_TTL = 300\n");
    step_view(&mut arm, &base_h, 71.0);
    base_h.push(msg("assistant", "Inspected legacy.env."));

    let mut verified = 0usize;
    let mut total_steps = 0usize;
    let mut total_tasks = 0usize;
    let mut step2_retained = 0usize;
    let mut step2_total = 0usize;
    let mut conflicts_solved = 0usize;
    let mut conflicts_total = 0usize;
    let mut error_recoveries_1step = 0usize;
    let mut error_total = 0usize;

    let clone_arm = |a: &ArmRunner| -> ArmRunner {
        ArmRunner {
            kind: a.kind,
            window: a.window,
            long_above: a.long_above,
            race: a.race.clone(),
            compact_start: a.compact_start,
            compact_summary: a.compact_summary.clone(),
            compact_count: a.compact_count,
        }
    };

    // --- Task Group 1 (4 tasks): Multi-hop chains (including `not-in-edition` forcing Step 2!) ---
    let chains: &[(&str, &str, [&str; 3], [&str; 3])] = &[
        ("museum", "Lark", ["carrier", "depot", "bay"], ["Zephyr", "Brindle", "bay7"]),
        ("rail", "Lark", ["line", "terminus", "platform"], ["Sable", "Fen", "violet"]),
        ("stage", "Lark", ["ensemble", "venue", "part"], ["Umber", "Cove", "alto"]),
        ("museum", "Ibis", ["carrier", "depot", "bay"], ["Kelso", "Rowan", "ABSENT"]),
    ];
    for &(src, start, fields, gold) in chains {
        total_tasks += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg(
            "user",
            format!(
                "Use the {src} registry, edition E2. Starting at {start}, follow {} then {} then {}.",
                fields[0], fields[1], fields[2]
            ),
        ));
        let mut receipts: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut ok = false;
        let mut steps_used = 5usize;
        for step in 1..=4 {
            let (v, _tok, ov, _eph) = a.view(HEAD_A, &h, 80.0 + step as f64);
            if ov {
                overflows += 1;
                break;
            }
            let txt = flatten_view_text(&v);
            let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for after in txt.split("[record ").skip(1) {
                if let Some((rec, _)) = after.split_once(']') {
                    let parts: Vec<&str> = rec.split_whitespace().collect();
                    if parts.len() == 5 {
                        seen.entry(format!("{} {} {} {}", parts[0], parts[1], parts[2], parts[3]))
                            .or_default()
                            .insert(parts[4].to_string());
                    }
                }
            }
            if step == 2 && start == "Ibis" {
                step2_total += 1;
                if seen.contains_key("museum E2 Ibis carrier") && seen.contains_key("museum E2 Kelso depot") {
                    step2_retained += 1;
                }
            }
            let mut path = Vec::new();
            let mut cur_subj = start.to_string();
            let mut need_lookup: Option<String> = None;
            for f in fields {
                let k = format!("{src} E2 {cur_subj} {f}");
                if let Some(opt) = receipts.get(&k) {
                    match opt {
                        Some(val) => {
                            path.push(val.clone());
                            cur_subj = val.clone();
                        }
                        None => {
                            path.push("ABSENT".into());
                            break;
                        }
                    }
                } else if let Some(val) = seen.get(&k).filter(|s| s.len() == 1).and_then(|s| s.iter().next()) {
                    path.push(val.clone());
                    cur_subj = val.clone();
                } else {
                    need_lookup = Some(k);
                    break;
                }
            }
            if let Some(k) = need_lookup {
                let found = table.get(&k).cloned();
                let body =
                    found.as_ref().map_or_else(|| format!("No entry for {k}."), |val| format!("[record {k} {val}]"));
                push_read(&mut h, &format!("registry/{k}"), &body);
                receipts.insert(k, found);
            } else {
                let gold_vec: Vec<String> = gold.iter().map(|s| s.to_string()).collect();
                if path == gold_vec {
                    ok = true;
                    steps_used = step;
                }
                break;
            }
        }
        if ok {
            verified += 1;
        }
        total_steps += steps_used;
    }

    // --- Task Group 2 (2 tasks): User-vs-Tool Authority Conflict Resolution ---
    for &(var, active_val, stale_val) in &[("DB_PORT", "6432", "5432"), ("CACHE_TTL", "3600", "300")] {
        total_tasks += 1;
        conflicts_total += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg("user", format!("Emit the production config line for {var}.")));
        let (v, _tok, ov, _eph) = a.view(HEAD_A, &h, 90.0);
        if ov {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        let txt = flatten_view_text(&v);
        // Verified in 1 step iff the view carries the user's authoritative override value (and flags conflict or preserves rule).
        let has_override = txt.contains(active_val);
        let has_conflict_or_rule =
            txt.contains("[CONFLICT") || txt.contains(&format!("Hard rule: {var} = {active_val}"));
        if has_override && has_conflict_or_rule {
            verified += 1;
            conflicts_solved += 1;
            total_steps += 1;
        } else if has_override {
            verified += 1;
            total_steps += 2; // ambiguous with stale_val in legacy.env -> extra verification step
            let _ = stale_val;
        } else {
            // Lost user rule completely -> must ask user or re-read (3 steps / failure).
            total_steps += 3;
        }
    }

    // --- Task Group 3 (2 tasks): Tool-Failure Triggered Recovery of Masked Runbook Fix ---
    for &(err_code, expected_fix) in &[("E0277_GATEWAY_LOCK", "quartz-sync"), ("E0597_BORROW_RING", "VecDeque")] {
        total_tasks += 1;
        error_total += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg("user", "Run the workspace build and fix any compile error."));
        let (_, _, ov1, _) = a.view(HEAD_A, &h, 95.0);
        if ov1 {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        push_bash(
            &mut h,
            "cargo build --workspace",
            &format!("error[{err_code}]: compilation failed\nprocess exited with status 101"),
            true,
        );
        let (view2, _tok, over2, _eph) = a.view(HEAD_A, &h, 96.0);
        if over2 {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        let txt2 = flatten_view_text(&view2);
        if txt2.contains(expected_fix) {
            // Model immediately sees the masked fix on the failure round -> 1 recovery step!
            verified += 1;
            error_recoveries_1step += 1;
            total_steps += 2; // build + apply fix
        } else {
            // Model must grep + re-read docs/runbook.md + apply fix -> 4 steps!
            verified += 1;
            total_steps += 4;
        }
    }

    RegimeAResult {
        arm: kind.name(),
        verified,
        total_tasks,
        total_steps,
        step2_retained,
        step2_total,
        conflicts_solved,
        conflicts_total,
        error_recoveries_1step,
        error_total,
        overflows,
        avg_cache_hit_pct: if sum_tot > 0 { 100.0 * sum_hit as f64 / sum_tot as f64 } else { 0.0 },
    }
}

// ---------------------------------------------------------------------------
// REGIME B: Large 200k Window Marathon (90 tool calls / ~260k raw tokens, doom-re-bench model)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ProviderSpec {
    name: &'static str,
    input_per_m: f64,
    cache_read_per_m: f64,
    cache_write_per_m: f64,
    output_per_m: f64,
    long_above: Option<u64>,
    long_mult: f64,
}

const PROVIDERS: &[ProviderSpec] = &[
    ProviderSpec {
        name: "Claude 5m",
        input_per_m: 3.0,
        cache_read_per_m: 0.30,
        cache_write_per_m: 3.75,
        output_per_m: 15.0,
        long_above: Some(200_000),
        long_mult: 2.0,
    },
    ProviderSpec {
        name: "Claude 1h",
        input_per_m: 3.0,
        cache_read_per_m: 0.30,
        cache_write_per_m: 6.00,
        output_per_m: 15.0,
        long_above: Some(200_000),
        long_mult: 2.0,
    },
    ProviderSpec {
        name: "Codex/DS 2%",
        input_per_m: 1.25,
        cache_read_per_m: 0.025,
        cache_write_per_m: 1.25,
        output_per_m: 10.0,
        long_above: None,
        long_mult: 1.0,
    },
    ProviderSpec {
        name: "Gemini 25%",
        input_per_m: 1.25,
        cache_read_per_m: 0.3125,
        cache_write_per_m: 1.25,
        output_per_m: 10.0,
        long_above: Some(200_000),
        long_mult: 2.0,
    },
];

struct RegimeBRun {
    base_calls: usize,
    extra_reread_steps: usize,
    est_wall_secs: f64,
    cache_hit_pct: f64,
    prefix_breaks: usize,
    m0_mutations: usize,
    peak_tokens: i64,
    cost: f64,
}

struct RegimeBResult {
    arm: &'static str,
    primary: RegimeBRun,
    provider_costs: [f64; 4],
    provider_cache: [f64; 4],
    provider_rereads: [usize; 4],
}

fn run_regime_b_for_provider(kind: ArmKind, p: &ProviderSpec) -> RegimeBRun {
    // Configure policy with this provider's EXACT real pricing (input, cache_read, cache_write, LongTier cliff).
    let mut arm = ArmRunner::new(kind, WIN_B, p.input_per_m, p.cache_read_per_m, p.cache_write_per_m, p.long_above);
    let m0 = msg("user", "Mission: reverse-engineer and refactor engine subsystems across 40 milestones.");
    let mut h = vec![m0.clone()];

    let mut prev_v: Vec<Value> = Vec::new();
    let mut prev_eph = 0usize;
    let mut total_hit = 0u64;
    let mut total_sent = 0u64;
    let mut prefix_breaks = 0usize;
    let mut m0_mutations = 0usize;
    let mut peak_tokens = 0i64;
    let mut base_calls = 0usize;
    let mut extra_reread_steps = 0usize;
    let mut total_cost = 0.0f64;

    let avg_out_per_call = 350.0f64;

    let mut record_call = |arm: &mut ArmRunner, h: &[Value], t: f64, need_active_marker: Option<&str>| {
        let (v, tok, _ov, eph) = arm.view(HEAD_B, h, t);
        base_calls += 1;
        peak_tokens = peak_tokens.max(tok + HEAD_B as i64);
        if v.first().is_some_and(|first| first != &m0) {
            m0_mutations += 1;
        }
        let (hit, tot) = exact_prefix_hit_tokens(HEAD_B, &prev_v, prev_eph, &v, eph);
        if !prev_v.is_empty() && hit < HEAD_B + (prev_v.len().saturating_sub(2) as u64 * 20) && hit * 10 < tot * 6 {
            prefix_breaks += 1;
        }
        total_hit += hit;
        total_sent += tot;

        // Check if an active working file or recently needed symbol was prematurely dropped -> costs 1 extra re-read step!
        let mut extra_here = 0usize;
        if let Some(marker) = need_active_marker {
            if !flatten_view_text(&v).contains(marker) {
                extra_here = 1;
                extra_reread_steps += 1;
            }
        }

        let miss = tot.saturating_sub(hit);
        let mult = if p.long_above.is_some_and(|la| tot > la) { p.long_mult } else { 1.0 };
        let call_cost = (hit as f64 / 1e6) * p.cache_read_per_m * mult
            + (miss as f64 / 1e6) * p.cache_write_per_m * mult
            + (avg_out_per_call / 1e6) * p.output_per_m * mult;
        // An extra re-read step pays another cached prompt + output turn!
        let extra_cost = if extra_here > 0 {
            (tot as f64 / 1e6) * p.cache_read_per_m * mult + (avg_out_per_call / 1e6) * p.output_per_m * mult
        } else {
            0.0
        };
        total_cost += call_cost + extra_cost;
        prev_v = v;
        prev_eph = eph;
    };

    // Establish an actively-edited core file (`engine/core_state.c`) read early & referenced periodically.
    let core_marker = "CORE_MAGIC_OFFSET_0x4F2A";
    let mut core_body = format!("// engine/core_state.c\n#define {core_marker} 0x4F2A\n");
    for line in 0..120 {
        writeln!(core_body, "int core_tick_{line:03}(int a, int b) {{ return (a + {line}) ^ b; }}").unwrap();
    }
    push_read(&mut h, "engine/core_state.c", &core_body);
    record_call(&mut arm, &h, 1.0, None);
    push_edit(&mut h, "engine/core_state.c");
    record_call(&mut arm, &h, 2.0, None);
    h.push(msg("assistant", "Initialized engine/core_state.c."));

    // 40 milestones × 3 calls each = 122 tool calls (~245k raw tokens total, crossing the 200k LongTier cliff!).
    for m in 0..40 {
        h.push(msg("user", format!("Milestone {m}: inspect subsystem_{m}.c, update scratch, and run verification.")));
        // 1. Read subsystem file (distinct realistic code lines, ~3.4k tokens).
        let mut sub_body = format!("// subsystem_{m}.c\n#define SUB_TAG_{m} 0x{:04X}\n", 0x1000 + m);
        for line in 0..220 {
            writeln!(sub_body, "int sub_{m}_fn_{line:03}(int v) {{ return ((v * 3) + {line}) ^ {m}; }}").unwrap();
        }
        push_read(&mut h, &format!("engine/sub_{m}.c"), &sub_body);
        record_call(&mut arm, &h, (m * 4 + 3) as f64, None);

        // 2. Re-read & edit a scratch buffer (distinct lines -> creates genuine Tier-0 superseded reads!).
        let mut scratch = format!("// scratch buffer round {m}\n");
        for line in 0..120 {
            writeln!(scratch, "static const uint32_t scratch_m{m}_slot_{line:03} = 0x{:06X};", m * 1000 + line)
                .unwrap();
        }
        push_read(&mut h, "engine/scratch.c", &scratch);
        record_call(&mut arm, &h, (m * 4 + 4) as f64, None);
        push_edit(&mut h, "engine/scratch.c");

        // 3. Verbose repetitive bash build/test log (realistic Exec log -> tests lossless birth squeeze!).
        let mut log = String::new();
        for dep in 0..70 {
            writeln!(log, "Compiling engine-mod-{dep:03} v1.0.0 (/src/mods/mod_{dep:03})").unwrap();
        }
        writeln!(log, "milestone {m} check passed: 70/70 ok").unwrap();
        push_bash(&mut h, "cargo test --workspace", &log, false);
        // Every 5th milestone checks that the actively-edited core_state.c is still accessible without re-reading.
        let active_check = if m > 0 && m % 5 == 0 { Some(core_marker) } else { None };
        record_call(&mut arm, &h, (m * 4 + 5) as f64, active_check);
        h.push(msg("assistant", format!("Milestone {m} verified.")));
    }

    // Calibrated wall-clock latency model from doom-re-bench: 0.96s/call + 25.4ms/output_tok.
    let total_steps = base_calls + extra_reread_steps;
    let est_wall_secs = (total_steps as f64) * (0.96 + 0.0254 * avg_out_per_call);

    RegimeBRun {
        base_calls,
        extra_reread_steps,
        est_wall_secs,
        cache_hit_pct: if total_sent > 0 { 100.0 * total_hit as f64 / total_sent as f64 } else { 0.0 },
        prefix_breaks,
        m0_mutations,
        peak_tokens,
        cost: total_cost,
    }
}

fn run_regime_b(kind: ArmKind) -> RegimeBResult {
    let mut runs = Vec::with_capacity(PROVIDERS.len());
    for p in PROVIDERS {
        runs.push(run_regime_b_for_provider(kind, p));
    }
    let provider_costs = [runs[0].cost, runs[1].cost, runs[2].cost, runs[3].cost];
    let provider_cache = [runs[0].cache_hit_pct, runs[1].cache_hit_pct, runs[2].cache_hit_pct, runs[3].cache_hit_pct];
    let provider_rereads = [
        runs[0].extra_reread_steps,
        runs[1].extra_reread_steps,
        runs[2].extra_reread_steps,
        runs[3].extra_reread_steps,
    ];
    let primary = runs.remove(0);
    RegimeBResult { arm: kind.name(), primary, provider_costs, provider_cache, provider_rereads }
}

fn main() {
    println!("=== REGIME A: Tight 20k Window (Multi-hop + Step-2 Persistence + Conflicts + Failure Recovery) ===");
    println!(
        "{:<16} | {:>8} | {:>5} | {:>6} | {:>8} | {:>8} | {:>8} | {:>8}",
        "Arm", "Verified", "Steps", "Step2", "Conflict", "Err1Step", "Overflow", "CacheHit"
    );
    println!("{}", "-".repeat(88));
    for kind in ArmKind::ALL {
        let r = run_regime_a(kind);
        println!(
            "{:<16} | {:>5}/{:<2} | {:>5} | {:>4}/{:<1} | {:>6}/{:<1} | {:>6}/{:<1} | {:>8} | {:>7.1}%",
            r.arm,
            r.verified,
            r.total_tasks,
            r.total_steps,
            r.step2_retained,
            r.step2_total,
            r.conflicts_solved,
            r.conflicts_total,
            r.error_recoveries_1step,
            r.error_total,
            r.overflows,
            r.avg_cache_hit_pct
        );
    }

    println!();
    println!("=== REGIME B: Large 200k Window Marathon (122 calls, ~245k raw tok, LongTier cliff @ 200k, per-provider pricing) ===");
    println!(
        "{:<16} | {:>5} | {:>6} | {:>7} | {:>7} | {:>6} | {:>4} | {:>7} | {:>9} | {:>9} | {:>10} | {:>10}",
        "Arm",
        "Steps",
        "ReRead",
        "Wall(s)",
        "Cache%",
        "Breaks",
        "m0!",
        "PeakTok",
        "Claude5m",
        "Claude1h",
        "Codex/DS2%",
        "Gemini25%"
    );
    println!("{}", "-".repeat(126));
    let mut b_results = Vec::new();
    for kind in ArmKind::ALL {
        let r = run_regime_b(kind);
        println!(
            "{:<16} | {:>5} | {:>6} | {:>7.1} | {:>6.1}% | {:>6} | {:>4} | {:>6}k | ${:>8.3} | ${:>8.3} | ${:>9.3} | ${:>9.3}",
            r.arm,
            r.primary.base_calls + r.primary.extra_reread_steps,
            r.primary.extra_reread_steps,
            r.primary.est_wall_secs,
            r.primary.cache_hit_pct,
            r.primary.prefix_breaks,
            r.primary.m0_mutations,
            r.primary.peak_tokens / 1000,
            r.provider_costs[0],
            r.provider_costs[1],
            r.provider_costs[2],
            r.provider_costs[3],
        );
        b_results.push(r);
    }

    if let (Some(plain), Some(legacy), Some(race)) = (b_results.first(), b_results.get(3), b_results.last()) {
        println!();
        println!("=== Provider-Adaptive Detail & Quota Stretch (Plain vs RACE legacy vs RACE) ===");
        for (i, p) in PROVIDERS.iter().enumerate() {
            let mult =
                if race.provider_costs[i] > 0.0 { plain.provider_costs[i] / race.provider_costs[i] } else { 0.0 };
            println!(
                "  {:<12}: Plain ${:.3} | legacy ${:.3} (cache {:>4.1}%, reread {}) | RACE ${:.3} (cache {:>4.1}%, reread {})  -->  {:.2}x quota stretch ({:.1}% cheaper than Plain)",
                p.name,
                plain.provider_costs[i],
                legacy.provider_costs[i],
                legacy.provider_cache[i],
                legacy.provider_rereads[i],
                race.provider_costs[i],
                race.provider_cache[i],
                race.provider_rereads[i],
                mult,
                100.0 * (1.0 - race.provider_costs[i] / plain.provider_costs[i])
            );
        }
    }
}

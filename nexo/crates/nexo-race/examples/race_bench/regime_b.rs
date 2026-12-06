//! Regime B: a 200k window marathon priced per provider (doom-re-bench model).

use super::*;

#[derive(Clone, Copy)]
pub(crate) struct ProviderSpec {
    pub(crate) name: &'static str,
    pub(crate) input_per_m: f64,
    pub(crate) cache_read_per_m: f64,
    pub(crate) cache_write_per_m: f64,
    pub(crate) output_per_m: f64,
    pub(crate) long_above: Option<u64>,
    pub(crate) long_mult: f64,
}

pub(crate) const PROVIDERS: &[ProviderSpec] = &[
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

pub(crate) struct RegimeBRun {
    pub(crate) base_calls: usize,
    pub(crate) extra_reread_steps: usize,
    pub(crate) est_wall_secs: f64,
    pub(crate) cache_hit_pct: f64,
    pub(crate) prefix_breaks: usize,
    pub(crate) m0_mutations: usize,
    pub(crate) peak_tokens: i64,
    pub(crate) cost: f64,
}

pub(crate) struct RegimeBResult {
    pub(crate) arm: &'static str,
    pub(crate) primary: RegimeBRun,
    pub(crate) provider_costs: [f64; 4],
    pub(crate) provider_cache: [f64; 4],
    pub(crate) provider_rereads: [usize; 4],
}

pub(crate) fn run_regime_b_for_provider(kind: ArmKind, p: &ProviderSpec) -> RegimeBRun {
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

pub(crate) fn run_regime_b(kind: ArmKind) -> RegimeBResult {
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

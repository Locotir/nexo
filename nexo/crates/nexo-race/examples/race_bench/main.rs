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

mod arms;
mod history;
mod regime_a;
mod regime_b;
use arms::*;
use history::*;
use regime_a::*;
use regime_b::*;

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

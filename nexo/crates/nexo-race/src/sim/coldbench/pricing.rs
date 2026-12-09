//! Multi-rate provider pricing and prefill-latency (TTFT) models for RACE-ColdBench v3.
//!
//! Captures the four pricing & latency regimes that real users run nexo against:
//! - `Codex` (`0.10x` cache read, 272k window)
//! - `Sonnet 5.5` (`1.25x` cache write, `0.05x` cache read, 200k `LongTier` cliff)
//! - `Fable 5.2` (`1.25x` cache write, `0.025x` cache read, 200k `LongTier` cliff)
//! - `FlatLocal` (`1.00x` flat token billing / local `llama.cpp` 1,000 tok/s prefill)

use serde::{Deserialize, Serialize};

/// Provider pricing & prefill-latency profile for ColdBench v3 evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PricingProfile {
    pub name: &'static str,
    /// Uncached input price ($ / 1M tokens).
    pub input_per_m: f64,
    /// Cache-write price ($ / 1M tokens; `1.25x` for 5m Anthropic writes).
    pub write_per_m: f64,
    /// Cache-read price ($ / 1M tokens).
    pub read_per_m: f64,
    /// Output price ($ / 1M tokens).
    pub out_per_m: f64,
    /// Optional `LongTier` prompt threshold in tokens (`None` if flat).
    pub long_above: Option<u64>,
    /// Multiplier applied to input prices when prompt crosses `long_above`.
    pub long_mult: f64,
    /// Nominal model context window in tokens.
    pub window: u64,
    /// Prompt cache TTL in seconds (`0.0` = single-slot / immediate expiry).
    pub cache_ttl: f64,
    /// Linear prefill throughput (miss tokens / second) for TTFT estimation.
    pub prefill_tok_per_s: f64,
    /// Quadratic attention latency coefficient (nanoseconds / token^2).
    pub quad_ns_per_tok2: f64,
    /// Whether this profile uses flat token billing (`r = 1.0`, `billing = "tokens"`).
    pub flat_rate: bool,
}

impl PricingProfile {
    pub const CODEX: Self = Self {
        name: "Codex (0.10x, 272k)",
        input_per_m: 1.00,
        write_per_m: 1.00,
        read_per_m: 0.10,
        out_per_m: 4.00,
        long_above: None,
        long_mult: 1.0,
        window: 272_000,
        cache_ttl: 300.0,
        prefill_tok_per_s: 8_000.0,
        quad_ns_per_tok2: 0.015,
        flat_rate: false,
    };

    pub const SONNET_55: Self = Self {
        name: "Sonnet 5.5 (1.25x/0.05x, 200k cliff)",
        input_per_m: 3.00,
        write_per_m: 3.75,
        read_per_m: 0.15,
        out_per_m: 15.00,
        long_above: Some(200_000),
        long_mult: 2.0,
        window: 1_000_000,
        cache_ttl: 300.0,
        prefill_tok_per_s: 6_000.0,
        quad_ns_per_tok2: 0.020,
        flat_rate: false,
    };

    pub const FABLE_52: Self = Self {
        name: "Fable 5.2 (1.25x/0.025x, 200k cliff)",
        input_per_m: 1.25,
        write_per_m: 1.5625,
        read_per_m: 0.03125,
        out_per_m: 10.00,
        long_above: Some(200_000),
        long_mult: 2.0,
        window: 1_000_000,
        cache_ttl: 300.0,
        prefill_tok_per_s: 7_500.0,
        quad_ns_per_tok2: 0.015,
        flat_rate: false,
    };

    pub const FLAT_LOCAL: Self = Self {
        name: "Flat/Local (1.00x, 1k tok/s)",
        input_per_m: 1.00,
        write_per_m: 1.00,
        read_per_m: 1.00,
        out_per_m: 1.00,
        long_above: None,
        long_mult: 1.0,
        window: 128_000,
        cache_ttl: 0.0,
        prefill_tok_per_s: 1_000.0,
        quad_ns_per_tok2: 0.10,
        flat_rate: true,
    };

    pub const ALL: [Self; 4] = [Self::CODEX, Self::SONNET_55, Self::FABLE_52, Self::FLAT_LOCAL];

    pub fn read_ratio(&self) -> f64 {
        if self.input_per_m > 0.0 {
            (self.read_per_m / self.input_per_m).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }

    pub fn write_ratio(&self) -> f64 {
        if self.input_per_m > 0.0 {
            (self.write_per_m / self.input_per_m).max(1.0)
        } else {
            1.0
        }
    }

    /// Input dollar cost for a single model call with `miss` uncached tokens and `hit` cached tokens.
    pub fn input_cost_usd(&self, miss: i64, hit: i64) -> f64 {
        let total = (miss + hit).max(0) as u64;
        let mult = if self.long_above.is_some_and(|c| total > c) { self.long_mult } else { 1.0 };
        let miss_f = miss.max(0) as f64;
        let hit_f = hit.max(0) as f64;
        mult * (miss_f * self.write_per_m + hit_f * self.read_per_m) / 1e6
    }

    /// Output dollar cost for `out_tokens`.
    pub fn output_cost_usd(&self, out_tokens: f64) -> f64 {
        out_tokens.max(0.0) * self.out_per_m / 1e6
    }

    /// Predicted Time-To-First-Token (milliseconds) combining linear prefill of uncached tokens
    /// plus quadratic attention latency over total active prompt length.
    pub fn ttft_ms(&self, miss: i64, total: i64) -> f64 {
        let miss_f = miss.max(0) as f64;
        let total_f = total.max(0) as f64;
        let linear = 1_000.0 * miss_f / self.prefill_tok_per_s.max(1.0);
        let quad = (self.quad_ns_per_tok2 * 1e-6) * total_f * total_f;
        linear + quad
    }
}

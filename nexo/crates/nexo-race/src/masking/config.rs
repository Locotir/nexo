use serde::{Deserialize, Serialize};

/// Operating mode for RACE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Passthrough: raw history untouched (benchmark control / user opt-out).
    Off,
    /// Simple Observation Masking baseline: masks old/superseded tool results only when
    /// approaching window ceiling or `LongTier` cliff; no speculative cuts, no evidence tail.
    Mask,
    /// Full RACE: prefix-stable economic Observation Masking + lossless birth squeeze +
    /// deterministic working state (`FileVersionTable`, `EntityStateLedger`, `FailureGuard`) +
    /// persistent turn-scoped `TurnEvidence` with tool-failure triggers.
    #[default]
    Auto,
}

/// Standardised work archetypes for adaptive active-window sizing (`W_cap`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkArchetype {
    /// 1–3 files, <20 turns: hold voluntary cuts below 48k, keep warm cache intact.
    LocalizedEdit,
    /// Heavy compiler/test traces and logs: aggressive intake capping + symbolic stubs.
    HeavyTraceDebug,
    /// Sequential multi-topic work (e.g. chapters / multi-repo): subtopic closure + AssocGraph.
    MultiTopicSequential,
    /// Concurrent multi-task switching (A/B/C): Task Frame Stack + Pinned Ledger.
    MultiTaskConcurrent,
    /// Multi-file architectural refactor: dependency-aware epoch batching, `protect_turns = 5`.
    CrossFileRefactor,
    /// Long marathon / synthesis near 272k–1M caps: sub-agents + tariff-cliff defense.
    MassiveMarathon,
}

/// Adaptive active context window cap:
/// `W_cap = min(W*(archetype), 0.40 * L_nominal, 0.90 * L_tariff_cliff)`.
pub fn recommended_active_window(
    archetype: WorkArchetype,
    nominal_window: u64,
    tariff_cliff: Option<u64>,
    small_model: bool,
) -> u64 {
    let base = match (archetype, small_model) {
        (WorkArchetype::LocalizedEdit, false) => 48_000,
        (WorkArchetype::LocalizedEdit, true) => 24_000,
        (WorkArchetype::HeavyTraceDebug, false) => 64_000,
        (WorkArchetype::HeavyTraceDebug, true) => 32_000,
        (WorkArchetype::MultiTopicSequential, false) => 48_000,
        (WorkArchetype::MultiTopicSequential, true) => 24_000,
        (WorkArchetype::MultiTaskConcurrent, false) => 64_000,
        (WorkArchetype::MultiTaskConcurrent, true) => 32_000,
        (WorkArchetype::CrossFileRefactor, false) => 96_000,
        (WorkArchetype::CrossFileRefactor, true) => 48_000,
        (WorkArchetype::MassiveMarathon, false) => 150_000,
        (WorkArchetype::MassiveMarathon, true) => 32_000,
    };
    let mut cap = base;
    if nominal_window > 0 {
        let eff = ((nominal_window as f64) * 0.40) as u64;
        if eff >= 4_000 {
            cap = cap.min(eff);
        }
    }
    if let Some(cliff) = tariff_cliff.filter(|&c| c > 0) {
        let safe_cliff = ((cliff as f64) * 0.90) as u64;
        if safe_cliff >= 4_000 {
            cap = cap.min(safe_cliff);
        }
    }
    cap
}

fn default_voluntary_floor() -> i64 {
    48_000
}

fn default_flat_phi_guard() -> f64 {
    1.5
}

/// The orthogonal configuration knobs of RACE (+ host compatibility flags).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// 1. Operating mode (`auto` | `mask` | `off`).
    pub mode: Mode,
    /// 2. Lossless birth squeeze on non-error `Exec` tool outputs (`true`).
    pub birth_squeeze: bool,
    /// 3. Safety multiplier `gamma` on `C_rewrite + C_risk` before a voluntary epoch (`1.15`).
    pub rewrite_margin: f64,
    /// 4. Planning horizon `H` in future model steps (`12`).
    pub horizon_steps: u32,
    /// 5. Fraction of model window triggering a forced Observation Masking epoch (`0.85`).
    pub ceiling_frac: f64,
    /// 6. Number of most-recent turns protected from non-superseded masking (`5`).
    pub protect_turns: usize,
    /// 7. Hard token cap on the single unified ephemeral tail block (`1200`).
    pub evidence_tokens: i64,
    /// 8. Base re-read probability prior for unmasked older tool outputs (`0.04`).
    pub reread_prior: f64,
    /// Minimum total prompt tokens before warm voluntary epoch cuts are considered (`48000`).
    /// Protects short localized sessions from breaking a warm prefix cache without amortization.
    #[serde(default = "default_voluntary_floor")]
    pub voluntary_floor: i64,
    /// Synthetic batching penalty `phi_guard` applied under flat-rate billing (`read_ratio >= 0.99`)
    /// so `billing="tokens"` batches cleanly instead of cutting every turn and wrecking TTFT (`1.5`).
    #[serde(default = "default_flat_phi_guard")]
    pub flat_phi_guard: f64,
    /// Host flag: expose `recall` tool (default `true`).
    pub recall: bool,
    /// Host flag: inject curator system directives (default `false` — clean view by default).
    pub directives: bool,
    /// Optional explicit cache-read price ratio override (for offline benchmarks / tests).
    pub ratio_override: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            birth_squeeze: true,
            rewrite_margin: 1.15,
            horizon_steps: 12,
            ceiling_frac: 0.85,
            protect_turns: 5,
            evidence_tokens: 1200,
            reread_prior: 0.04,
            voluntary_floor: default_voluntary_floor(),
            flat_phi_guard: default_flat_phi_guard(),
            recall: true,
            directives: false,
            ratio_override: None,
        }
    }
}

/// Whether `spec` explicitly selects the masking engine (`masking=1`, `masking=auto|mask|off`, or
/// `engine=masking`).
pub fn is_masking_spec(spec: &str) -> bool {
    spec.split(';').map(str::trim).filter(|s| !s.is_empty()).any(|kv| {
        let Some((k, v)) = kv.split_once('=') else { return false };
        let (k, v) = (k.trim(), v.trim());
        (matches!(k, "masking") && matches!(v, "1" | "true" | "auto" | "mask" | "off"))
            || (k == "engine" && matches!(v, "masking"))
    })
}

/// Whether `spec` explicitly selects the legacy RACE engine (`engine=legacy`, `legacy=1`, `v1=1`)
/// or supplies any legacy-only `D_SPEC` knob (e.g. `eoq`, `target`, `cap`, `hard`, `dedup`,
/// `apart`, `still`, `relations`, `segments`, `epoch`, `nudge`, `floor`, etc.).
///
/// Empty specs (`""`) and specs using the modern RACE knobs (`mode`, `birth_squeeze`,
/// `rewrite_margin`, `horizon_steps`, `ceiling_frac`, `protect_turns`, `evidence_tokens`,
/// `reread_prior`, plus universal flags `recall`, `directives`, `ratio`) run the upgraded
/// RACE engine by default.
pub fn uses_legacy_spec(spec: &str) -> bool {
    if is_masking_spec(spec) {
        return false;
    }
    spec.split(';').map(str::trim).filter(|s| !s.is_empty()).any(|kv| {
        let Some((k, v)) = kv.split_once('=') else { return false };
        let (k, v) = (k.trim(), v.trim());
        if (k == "engine" && matches!(v, "legacy" | "v1"))
            || (matches!(k, "legacy" | "v1") && matches!(v, "1" | "true"))
        {
            return true;
        }
        if matches!(k, "recall" | "directives" | "ratio") {
            return false;
        }
        crate::params::D_SPEC.split(';').filter_map(|p| p.split_once('=').map(|(pk, _)| pk.trim())).any(|pk| pk == k)
    })
}

/// Strip explicit legacy selector tokens (`engine=legacy`, `legacy=1`, `v1=1`) before parsing
/// legacy `params()`.
pub(crate) fn strip_legacy_selector(spec: &str) -> String {
    spec.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|kv| {
            let Some((k, v)) = kv.split_once('=') else { return true };
            let (k, v) = (k.trim(), v.trim());
            !((k == "engine" && matches!(v, "legacy" | "v1"))
                || (matches!(k, "legacy" | "v1") && matches!(v, "1" | "true")))
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn parse_bool(k: &str, v: &str) -> Result<bool, String> {
    match v {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(format!("RACE setting {k} expects 0 or 1, not {v:?}")),
    }
}

fn parse_mode(v: &str) -> Result<Mode, String> {
    match v {
        "auto" | "1" | "true" => Ok(Mode::Auto),
        "mask" => Ok(Mode::Mask),
        "off" | "0" | "false" => Ok(Mode::Off),
        _ => Err(format!("RACE mode must be auto, mask, or off, not {v:?}")),
    }
}

impl Config {
    /// Parse a RACE `key=value;...` spec strictly over its 8 orthogonal knobs.
    pub fn parse(spec: &str) -> Result<Config, String> {
        let mut cfg = Config::default();
        for item in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let Some((k, v)) = item.split_once('=') else {
                return Err(format!("RACE setting must be key=value, not {item:?}"));
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "masking" => {
                    if matches!(v, "auto" | "mask" | "off") {
                        cfg.mode = parse_mode(v)?;
                    } else if !matches!(v, "1" | "true") {
                        return Err(format!("RACE selector {k} expects 1, auto, mask, or off, not {v:?}"));
                    }
                }
                "engine" => {
                    if !matches!(v, "masking" | "default" | "race") {
                        return Err(format!("RACE selector engine expects default/race, not {v:?}"));
                    }
                }
                "mode" => cfg.mode = parse_mode(v)?,
                "birth_squeeze" => cfg.birth_squeeze = parse_bool(k, v)?,
                "rewrite_margin" => {
                    let x: f64 = v.parse().map_err(|_| format!("rewrite_margin must be a number, not {v:?}"))?;
                    if !x.is_finite() || x < 0.1 || x > 20.0 {
                        return Err(format!("rewrite_margin must be in 0.1..=20.0, not {x}"));
                    }
                    cfg.rewrite_margin = x;
                }
                "horizon_steps" => {
                    let n: u32 = v.parse().map_err(|_| format!("horizon_steps must be an integer, not {v:?}"))?;
                    if !(1..=200).contains(&n) {
                        return Err(format!("horizon_steps must be in 1..=200, not {n}"));
                    }
                    cfg.horizon_steps = n;
                }
                "ceiling_frac" => {
                    let x: f64 = v.parse().map_err(|_| format!("ceiling_frac must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.50..=0.98).contains(&x) {
                        return Err(format!("ceiling_frac must be in 0.50..=0.98, not {x}"));
                    }
                    cfg.ceiling_frac = x;
                }
                "protect_turns" => {
                    let n: usize = v.parse().map_err(|_| format!("protect_turns must be an integer, not {v:?}"))?;
                    if n > 50 {
                        return Err(format!("protect_turns must be <= 50, not {n}"));
                    }
                    cfg.protect_turns = n;
                }
                "evidence_tokens" => {
                    let n: i64 = v.parse().map_err(|_| format!("evidence_tokens must be an integer, not {v:?}"))?;
                    if !(0..=16_000).contains(&n) {
                        return Err(format!("evidence_tokens must be in 0..=16000, not {n}"));
                    }
                    cfg.evidence_tokens = n;
                }
                "reread_prior" => {
                    let x: f64 = v.parse().map_err(|_| format!("reread_prior must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.0..=1.0).contains(&x) {
                        return Err(format!("reread_prior must be in 0.0..=1.0, not {x}"));
                    }
                    cfg.reread_prior = x;
                }
                "voluntary_floor" => {
                    let n: i64 = v.parse().map_err(|_| format!("voluntary_floor must be an integer, not {v:?}"))?;
                    if !(0..=500_000).contains(&n) {
                        return Err(format!("voluntary_floor must be in 0..=500000, not {n}"));
                    }
                    cfg.voluntary_floor = n;
                }
                "flat_phi_guard" => {
                    let x: f64 = v.parse().map_err(|_| format!("flat_phi_guard must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.0..=10.0).contains(&x) {
                        return Err(format!("flat_phi_guard must be in 0.0..=10.0, not {x}"));
                    }
                    cfg.flat_phi_guard = x;
                }
                "recall" => cfg.recall = parse_bool(k, v)?,
                "directives" => cfg.directives = parse_bool(k, v)?,
                "ratio" => {
                    let x: f64 = v.parse().map_err(|_| format!("ratio must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.0..=1.0).contains(&x) {
                        return Err(format!("ratio must be in 0.0..=1.0, not {x}"));
                    }
                    cfg.ratio_override = Some(x);
                }
                _ => return Err(format!("unknown RACE setting {k:?}")),
            }
        }
        Ok(cfg)
    }
}

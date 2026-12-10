use reqwest::header::HeaderMap;
use serde_json::{json, Value};

use super::codex::header;
use super::model::{Meter, PlanUsage, COPILOT};

/// A reset instant, not just a billing date. A date alone gives no local hour or countdown.
pub(super) fn date_secs(s: &str) -> Option<i64> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok().map(|t| t.unix_timestamp())
}

pub(super) fn quota_meter(slot: &str, label: &str, q: &Value, resets_at: Option<i64>) -> Option<Meter> {
    if q["unlimited"].as_bool().unwrap_or(false) {
        return None;
    }
    let total = q["entitlement"].as_f64().filter(|e| *e > 0.0)?;
    let left_pct = q["percent_remaining"].as_f64().or_else(|| q["remaining"].as_f64().map(|r| r / total * 100.0))?;
    let used_pct = (100.0 - left_pct).max(0.0);
    let used = (total * used_pct / 100.0).round() as u64;
    Some(Meter {
        slot: slot.into(),
        label: label.into(),
        used_pct,
        counts: Some((used, total as u64)),
        window_minutes: None,
        resets_at,
        observed_at: None,
    })
}

/// The answer of `GET /copilot_internal/user`.
pub fn copilot_from_user(v: &Value, now: i64) -> Option<PlanUsage> {
    let resets_at = v["quota_reset_date_utc"]
        .as_str()
        .and_then(date_secs)
        .or_else(|| v["quota_reset_date"].as_str().and_then(date_secs));
    let snaps = &v["quota_snapshots"];
    let mut meters = Vec::new();
    for (key, q) in snaps.as_object().into_iter().flatten() {
        let slot = if key == "premium_interactions" { "premium" } else { key.as_str() };
        meters.extend(quota_meter(slot, slot, q, resets_at));
    }
    meters.sort_by_key(|m| super::model::slot_rank(&m.slot));
    let plan = v["copilot_plan"].as_str().map(String::from);
    if meters.is_empty() && plan.is_none() {
        return None;
    }
    Some(PlanUsage { kind: COPILOT.into(), plan, meters, credits: None, seen: now })
}

/// Copilot's `x-quota-snapshot-premium_interactions` header: `ent=300&ov=0.0&ovPerm=false&rem=29.5&rst=2026-12-01T00:00:00Z`
/// (`rem` is the percentage left).
pub fn copilot_from_header(h: &HeaderMap, now: i64) -> Option<PlanUsage> {
    let raw =
        header(h, "x-quota-snapshot-premium_interactions").or_else(|| header(h, "x-quota-snapshot-premium_models"))?;
    let get = |k: &str| raw.split('&').find_map(|p| p.strip_prefix(k).and_then(|r| r.strip_prefix('=')));
    let total: f64 = get("ent")?.parse().ok().filter(|e: &f64| *e > 0.0)?;
    let left: f64 = get("rem")?.parse().ok()?;
    let q = json!({"entitlement": total, "percent_remaining": left, "unlimited": false});
    let meter = quota_meter("premium", "premium", &q, get("rst").and_then(date_secs))?;
    Some(PlanUsage { kind: COPILOT.into(), plan: None, meters: vec![meter], credits: None, seen: now })
}

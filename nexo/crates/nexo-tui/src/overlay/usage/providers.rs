//! Per-provider rows of `/usage`. Only values already in memory reach the renderer.

use super::*;
use crate::render::wrap::{format_age, wrap_plain};
use nexo_agent::session_scan::ProviderCost;
use nexo_core::{config::Billing, ProviderConfig};
use nexo_providers::usage::{self, Account, PlanUsage};
use time::{OffsetDateTime, UtcOffset};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Api,
    Plan,
    Unknown,
}

fn mode(account: Option<&Account>, cfg: &ProviderConfig) -> Mode {
    match account {
        Some(Account::Key) => Mode::Api,
        Some(Account::Subscription(_)) => Mode::Plan,
        // A missing login does not erase the local spend of a configured API account.
        _ if cfg.billing() == Billing::Api && (cfg.needs_key() || cfg.billing.is_some()) => Mode::Api,
        None if matches!(cfg.billing(), Billing::Plan | Billing::Tokens) => Mode::Plan,
        _ => Mode::Unknown,
    }
}

pub(super) fn on_plan(app: &App) -> bool {
    app.opts.providers.iter().any(|(n, c)| n == &app.provider && mode(app.quota.readings.account(n), c) == Mode::Plan)
}

/// The CLI also passes presets used by setup. A preset that was never configured is not an account.
fn configured(app: &App, name: &str, cfg: &ProviderConfig) -> bool {
    app.quota.configured.as_ref().is_none_or(|names| names.contains(name))
        || name == app.provider
        || matches!(app.quota.readings.account(name), Some(Account::Subscription(_) | Account::Key))
        || (cfg.needs_key() && app.opts.models.iter().any(|(p, _)| p == name))
        || app.scan.as_ref().is_some_and(|local| local.iter().any(|(p, _)| p == name))
}

fn reset_text(reset: Option<i64>, now: i64, offset: Option<UtcOffset>) -> String {
    let Some(utc) = reset.filter(|s| *s > 0).and_then(|s| OffsetDateTime::from_unix_timestamp(s).ok()) else {
        return "reset unknown".into();
    };
    let ts = utc.unix_timestamp();
    let (at, zone) = offset.map_or((utc, "UTC · local time unknown"), |o| (utc.to_offset(o), "local"));
    let clock = format!("{:02}-{:02} {:02}:{:02} {zone}", u8::from(at.month()), at.day(), at.hour(), at.minute());
    if ts <= now {
        format!("reset at {clock}")
    } else {
        format!("resets in {} · {clock}", usage::long_span(ts - now))
    }
}

fn meter_lines(
    theme: &Theme,
    plan: &PlanUsage,
    w: usize,
    t: f64,
    now: i64,
    offset: impl Fn(i64) -> Option<UtcOffset>,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for m in &plan.meters {
        let stale = m.resets_at.is_some_and(|s| s > 0) && m.is_stale(now);
        let colour = if stale {
            theme.dim
        } else if m.used_pct >= 100.0 {
            theme.error
        } else if m.used_pct >= 80.0 {
            theme.warn
        } else {
            theme.accent
        };
        let percent = format!("{:.2}", m.used_pct);
        let used = percent.trim_end_matches('0').trim_end_matches('.');
        let value = if stale {
            format!("unknown (last {used}% used)")
        } else {
            let left = match m.counts {
                Some((used, total)) => format!("{}/{total} left", total.saturating_sub(used)),
                None => format!("{:.0}% left", m.left_pct()),
            };
            format!("{used}% used · {left}")
        };
        let label = if plan.kind == usage::CODEX && m.window_minutes.is_none() { &m.slot } else { &m.label };
        let label_width = crate::render::wrap::width(label).max(9);
        let cells = w.saturating_sub(label_width + 2 + crate::render::wrap::width(&value)).min(24);
        if cells >= 8 && !stale {
            let mut row = vec![Span::raw(format!("{label:<9}"))];
            row.extend(bar_spans(theme, m.used_pct / 100.0, cells, colour, t));
            row.push(Span::styled(format!("  {value}"), theme.style(colour)));
            out.push(Line::from(row));
        } else {
            out.extend(wrap_plain(&format!("{label}  {value}"), w, theme.style(colour), &[]));
        }
        let when = reset_text(m.resets_at, now, m.resets_at.and_then(&offset));
        let seen = m.observed_at.unwrap_or(plan.seen);
        let age = if seen > 0 && seen <= now {
            format!("seen {} ago", format_age((now - seen) as u64))
        } else {
            "seen: unknown".into()
        };
        out.extend(wrap_plain(&format!("{when} · {age}"), w, theme.dim(), &[Span::raw("  ")]));
    }
    if plan.meters.is_empty() {
        out.push(Line::from(Span::styled("limits  unknown", theme.dim())));
    }
    if let Some(balance) = &plan.credits {
        out.extend(wrap_plain(&format!("credits  {balance}"), w, theme.dim(), &[]));
    }
    out
}

fn spend_lines(theme: &Theme, w: usize, amounts: [Option<ProviderCost>; 2]) -> Vec<Line<'static>> {
    let money = |v: Option<ProviderCost>| match v {
        Some(cost) if cost.partial => format!("${:.4} (partial)", cost.usd),
        Some(cost) => format!("${:.4}", cost.usd),
        None => "unknown".into(),
    };
    let text = format!("Nexo spend · today {} · this month {}", money(amounts[0]), money(amounts[1]));
    wrap_plain(&text, w, theme.dim(), &[])
}

pub(super) fn lines(app: &App, w: usize, t: f64) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let now = nexo_core::auth::now() as i64;
    let store = &app.quota.readings;
    let mut kinds = std::collections::BTreeMap::new();
    let mut hosts = std::collections::BTreeMap::new();
    let mut profiles: Vec<_> = app
        .opts
        .providers
        .iter()
        .filter(|(n, c)| configured(app, n, c))
        .map(|(name, cfg)| {
            let kind = usage::kind_of(cfg);
            let host = usage::host_of(&cfg.base_url);
            if let Some(k) = kind {
                *kinds.entry(k).or_insert(0usize) += 1;
            }
            if !host.is_empty() {
                *hosts.entry(host.clone()).or_insert(0usize) += 1;
            }
            (name, cfg, kind, host)
        })
        .collect();
    profiles.sort_by_key(|(name, ..)| *name != &app.provider);
    let mut out = Vec::new();
    if app.quota.configured.is_some() && !app.provider.is_empty() && !profiles.iter().any(|(n, ..)| *n == &app.provider)
    {
        out.extend(wrap_plain(&format!("{} · unknown", app.provider), w, theme.dim(), &[]));
    } else if profiles.is_empty() {
        // An embedder need not pass the provider configurations. Keep its one-line empty state.
        out.push(Line::from(Span::styled(format!("no plan or rate-limit figure from {}", app.provider), theme.dim())));
        return out;
    }
    for (name, cfg, kind, host) in profiles {
        let active = name == &app.provider;
        let mode = mode(store.account(name), cfg);
        // Family/host-only headers cannot distinguish two configured accounts. A fetch can.
        let unique_plan = kind.is_some_and(|k| kinds.get(k) == Some(&1));
        let unique_host = hosts.get(&host) == Some(&1);
        let current = app.plan_usage.as_ref().filter(|_| active);
        let named = match store.account(name) {
            Some(Account::Subscription(p)) => p.as_ref(),
            _ => None,
        };
        let plan = if mode == Mode::Plan && unique_plan {
            kind.and_then(|k| store.family_for(name, k))
                .or(named)
                .or_else(|| current.filter(|p| Some(p.kind.as_str()) == kind && store.get(&p.kind).is_none()))
        } else if mode == Mode::Plan {
            named
        } else {
            None
        };
        let limits = if unique_host {
            let key = format!("{}{host}", usage::LIMITS);
            store.get(&key).or(current.filter(|p| p.kind == key))
        } else {
            None
        };
        let label = match (mode, plan) {
            (_, Some(p)) => {
                let tier = p.plan.as_deref().map(|s| format!(" · {s}")).unwrap_or_default();
                format!("{name} · {}{tier} plan", p.name())
            }
            (Mode::Plan, _) => format!("{name} · subscription"),
            (Mode::Api, _) => format!("{name} · API key"),
            _ => name.clone(),
        };
        out.push(Line::default());
        out.extend(wrap_plain(&label, w, theme.bold(theme.fg), &[]));
        if active {
            if let Some(status) = app.quota.status_for(name, now) {
                out.extend(wrap_plain(&status, w, theme.dim(), &[]));
            }
        }
        match mode {
            Mode::Api => out.extend(spend_lines(theme, w, app.insights.provider_spend(name, now))),
            Mode::Plan if plan.is_none() && limits.is_some() => {
                out.push(Line::from(Span::styled("plan limits  unknown", theme.dim())))
            }
            Mode::Plan if plan.is_none() => out.extend(wrap_plain(
                &format!("unknown · no plan or rate-limit figure from {name}"),
                w,
                theme.dim(),
                &[],
            )),
            Mode::Unknown => out.push(Line::from(Span::styled("unknown", theme.dim()))),
            _ => {}
        }
        if let Some(p) = plan {
            out.extend(meter_lines(theme, p, w, t, now, |ts| app.quota.reset_offset(ts)));
        } else if let Some(limits) = limits {
            out.extend(wrap_plain(&limits.name(), w, theme.dim(), &[]));
            out.extend(meter_lines(theme, limits, w, t, now, |ts| app.quota.reset_offset(ts)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_agent::session_scan::{day_of, digest_reader, ProviderSpend, Report};
    use serde_json::json;
    use time::macros::datetime;

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn usage_providers_subscription_shows_local_reset_and_age() {
        let now = datetime!(2027-01-15 10:00 UTC).unix_timestamp();
        let reset = now + 3 * 3600 + 12 * 60;
        let plan = usage::codex_from_usage(
            &json!({"rate_limit": {
                "primary_window": {"used_percent": 37.5, "limit_window_seconds": 18000, "reset_at": reset},
                "secondary_window": {"used_percent": 0, "limit_window_seconds": 604800}
            }}),
            now - 240,
        )
        .unwrap();
        let offset = |_| UtcOffset::from_hms(2, 0, 0).ok();
        let rendered = |at, w| meter_lines(&Theme::dark(), &plan, w, 1.0, at, offset);
        let s = text(&rendered(now, 78));
        assert!(s.contains("37.5% used") && s.contains("resets in 3h 12m · 01-15 15:12 local · seen 4m ago"), "{s}");
        assert!(s.contains("0% used") && s.contains("reset unknown"), "{s}");
        assert!(text(&rendered(reset, 78)).contains("unknown (last 37.5% used)"));
        assert!(rendered(now, 30).iter().all(|l| l.width() <= 30));
    }

    #[test]
    fn usage_providers_api_uses_recorded_today_and_calendar_month() {
        // Local March includes the first charge at 22:00 UTC on Feb 28, even on Mar 31.
        let stamp = |ts, cost| json!({"type":"usage","kind":"main","model":"shared","ts":ts,"cost_usd":cost});
        let log: String = [
            json!({"type":"meta","provider":"alpha","model":"shared"}),
            stamp("2027-02-28T21:59:59Z", 8.0),
            stamp("2027-02-28T22:00:00Z", 2.0),
            stamp("2027-03-30T23:10:00Z", 1.25),
            json!({"type":"model","provider":"beta","model":"shared"}),
            stamp("2027-03-31T02:00:00Z", 4.0),
            stamp("2027-03-31T22:00:00Z", 8.0), // already April locally
        ]
        .iter()
        .map(|l| format!("{l}\n"))
        .collect();
        let offset = 2 * 3600;
        let mut report = Report {
            today: day_of(datetime!(2027-03-31 10:00 UTC).unix_timestamp(), offset),
            sessions: vec![digest_reader("s", log.as_bytes(), offset).into()],
            eligible: 1,
            included: 1,
            ..Report::default()
        };
        let spend = ProviderSpend::of(&report);
        assert_eq!(
            text(&spend_lines(&Theme::dark(), 78, spend.recorded("alpha"))),
            "Nexo spend · today $1.2500 · this month $3.2500"
        );
        assert_eq!(spend.get("beta"), [Some(4.0); 2]);
        assert_eq!(spend.get("unused"), [None; 2]);

        // A missing price earlier in the month must not mark today's total partial.
        let mut unpriced = stamp("2027-03-30T21:59:59Z", 0.0);
        unpriced["usage"] = json!({"input":1});
        let gap = format!("{}\n{unpriced}\n", json!({"type":"model","provider":"alpha","model":"shared"}));
        report.sessions.push(digest_reader("gap", gap.as_bytes(), offset).into());
        report.eligible += 1;
        report.included += 1;
        let spend = ProviderSpend::of(&report);
        assert_eq!(spend.get("alpha"), [Some(1.25), None]);
        assert_eq!(spend.get("beta"), [Some(4.0); 2]);
        assert_eq!(
            text(&spend_lines(&Theme::dark(), 78, spend.recorded("alpha"))),
            "Nexo spend · today $1.2500 · this month $3.2500 (partial)"
        );
        report.eligible += 1;
        assert_eq!(ProviderSpend::of(&report).get("alpha"), [None; 2]);
    }

    #[test]
    fn usage_providers_missing_reading_shows_unknown() {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(crate::TuiOptions::default(), tx);
        let mut cfg = ProviderConfig::new("mock", "https://example.invalid", None);
        cfg.auth = Some("empty".into()); // the default entry name is not evidence of a key
        app.opts.providers = vec![("empty".into(), cfg.clone()), ("unused-preset".into(), cfg)];
        app.quota.configured = Some(["empty".into()].into());
        let s = text(&lines(&app, 48, 1.0));
        assert!(s.contains("empty\nunknown"), "{s}");
        assert!(!s.contains("unused-preset") && !s.contains(['$', '%']), "{s}");
    }

    #[test]
    fn usage_providers_keyed_spend_survives_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let ts = OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap();
        let call = |kind, cost| json!({"type":"usage","kind":kind,"model":"shared","usage":{"input":10},"cost_usd":cost,"ts":ts});
        let log: String = [
            json!({"type":"model","provider":"keyed","model":"shared"}),
            call("main", 1.0),
            call("suggest", 0.25),
            call("check_in", 0.125),
            call("goal_check", 0.125),
            call("main", 0.0),
            call("sub", 4.0),
        ]
        .iter()
        .map(|l| format!("{l}\n"))
        .collect();
        std::fs::write(dir.path().join("known.jsonl"), log).unwrap();
        let other = format!("{}\n{}\n", json!({"type":"model","model":"shared"}), call("main", 8.0));
        std::fs::write(dir.path().join("other.jsonl"), other).unwrap();

        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(crate::TuiOptions::default(), tx);
        let mut cfg = ProviderConfig::new("openai-chat", "https://example.invalid/v1", None);
        cfg.api_key_cmd = Some("unused".into());
        app.opts.providers = vec![("keyed".into(), cfg)];
        app.quota.configured = Some(["keyed".into()].into());
        app.insights = crate::insights::Scanner::in_dir(Some(dir.path().to_owned()));
        app.insights.ensure();
        let start = std::time::Instant::now();
        while !app.insights.poll() && start.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let s = text(&lines(&app, 78, 1.0));
        assert!(
            s.contains("keyed · API key\nNexo spend · today $1.5000 (partial) · this month $1.5000 (partial)"),
            "{s}"
        );
    }

    #[test]
    fn usage_providers_missing_login_does_not_hide_configured_api_billing() {
        let mut cfg = ProviderConfig::new("openai-chat", "https://example.invalid", None);
        cfg.login = Some("codex".into());
        assert!(mode(None, &cfg) == Mode::Plan);
        assert!(mode(Some(&Account::Missing), &cfg) == Mode::Unknown);
        cfg.billing = Some(Billing::Api);
        assert!(mode(Some(&Account::Missing), &cfg) == Mode::Api);
        assert!(mode(Some(&Account::Subscription(None)), &cfg) == Mode::Plan);
    }
}

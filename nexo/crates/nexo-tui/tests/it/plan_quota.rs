//! What is left of a subscription plan: a compact item in the status bar, the detail in `/usage`, and
//! nothing for a provider that runs on a key.

use std::path::PathBuf;

use nexo_core::ProviderConfig;
use nexo_providers::usage::{Meter, PlanUsage};
use nexo_tui::commands::Command;
use nexo_tui::theme::Theme;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app(login: Option<&str>) -> App {
    std::env::set_var("NEXO_T_QUOTA_KEY", "k");
    let mut cfg = ProviderConfig::new("openai-chat", "https://api.example", Some("NEXO_T_QUOTA_KEY"));
    cfg.login = login.map(String::from);
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "p".into(),
        model: "m".into(),
        providers: vec![("p".into(), cfg)],
        theme: "dark".into(),
        animations: false,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.unlock();
    a
}

fn meter(slot: &str, label: &str, pct: f64, minutes: u64, in_secs: i64) -> Meter {
    Meter {
        slot: slot.into(),
        label: label.into(),
        used_pct: pct,
        counts: None,
        window_minutes: Some(minutes),
        resets_at: Some(nexo_core::auth::now() as i64 + in_secs),
        observed_at: Some(nexo_core::auth::now() as i64),
    }
}

fn plan(five: f64, week: f64) -> PlanUsage {
    PlanUsage {
        kind: "codex".into(),
        plan: Some("plus".into()),
        meters: vec![meter("primary", "5h", five, 300, 2 * 3600), meter("secondary", "wk", week, 10_080, 4 * 86_400)],
        credits: None,
        seen: 0,
    }
}

fn draw(a: &mut App, width: u16) -> Terminal<TestBackend> {
    let mut t = Terminal::new(TestBackend::new(width, 30)).unwrap();
    draw_frame(&mut t, a).unwrap();
    t
}

fn screen(a: &mut App, width: u16) -> String {
    rows_of(draw(a, width).backend().buffer()).join("\n")
}

#[test]
fn the_status_bar_shows_both_windows_with_their_reset() {
    let mut a = app(Some("codex"));
    a.plan_usage = Some(plan(37.0, 12.0));
    let s = screen(&mut a, 140);
    assert!(s.contains("5h 63% ↻2h · wk 88% ↻4d"), "{s}");
    // an 80-column bar still has room for the resets; a narrower one keeps the figures and drops the
    // resets; a very narrow one drops the item
    let s = screen(&mut a, 80);
    assert!(s.contains("5h 63% ↻2h · wk 88% ↻4d"), "{s}");
    let s = screen(&mut a, 70);
    assert!(s.contains("5h 63% · wk 88%") && !s.contains('↻'), "{s}");
    let s = screen(&mut a, 50);
    assert!(!s.contains("5h 63%"), "{s}");
}

#[test]
fn a_window_over_80_percent_turns_warm_and_a_spent_one_red() {
    let theme = Theme::pick("dark");
    let mut a = app(Some("codex"));
    let mut p = plan(85.0, 100.0);
    // High usage, but on track to reach the reset: only exhaustion should be red here.
    p.meters[0].resets_at = Some(nexo_core::auth::now() as i64 + 10 * 60);
    a.plan_usage = Some(p);
    let t = draw(&mut a, 140);
    let rows = rows_of(t.backend().buffer());
    let (y, row) = rows.iter().enumerate().find(|(_, r)| r.contains("5h 15%")).expect("the item");
    let colour_of = |needle: &str| {
        let x = row[..row.find(needle).unwrap()].chars().count() as u16;
        t.backend().buffer()[(x, y as u16)].fg
    };
    assert_eq!(colour_of("5h 15%"), theme.warn);
    assert_eq!(colour_of("wk 0%"), theme.error);
}

#[test]
fn the_usage_window_has_the_detail_of_each_window() {
    let mut a = app(Some("codex"));
    a.plan_usage = Some(plan(37.0, 12.0));
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("plus plan") || s.contains("ChatGPT · plus plan"), "{s}");
    assert!(s.contains("63% left") && s.contains("resets in 2h"), "{s}");
    assert!(s.contains("88% left") && s.contains("resets in 4d"), "{s}");
}

#[test]
fn usage_points_only_the_active_subscription_to_its_official_tool() {
    let mut a = app(Some("codex"));
    let mut claude = ProviderConfig::new("anthropic", "https://api.example", None);
    claude.login = Some("claude".into());
    a.opts.providers.push(("other".into(), claude));
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("Check resets and redemption in:") && s.contains("Codex CLI: /usage"), "{s}");
    assert!(s.contains("Use the matching provider account.") && !s.contains("claude.ai/settings/usage"), "{s}");

    a.opts.providers[0].1.login = Some("chatgpt".into());
    let s = screen(&mut a, 140);
    assert!(s.contains("Check resets and redemption in:") && s.contains("Codex CLI: /usage"), "{s}");
    assert!(!s.contains("claude.ai/settings/usage"), "{s}");

    a.provider = "other".into();
    let s = screen(&mut a, 140);
    assert!(s.contains("Check usage and reset in:") && s.contains("https://claude.ai/settings/usage"), "{s}");
    assert!(!s.contains("redemption") && !s.contains("Codex CLI: /usage"), "{s}");

    a.opts.providers[1].1.login = None;
    let s = screen(&mut a, 140);
    assert!(
        !s.contains("Check resets and redemption")
            && !s.contains("Check usage and reset")
            && !s.contains("claude.ai/settings/usage"),
        "{s}"
    );

    a.opts.providers[1].1.login = Some("xai".into());
    let s = screen(&mut a, 140);
    assert!(
        !s.contains("Check resets and redemption")
            && !s.contains("Check usage and reset")
            && !s.contains("Codex CLI: /usage"),
        "{s}"
    );

    a.provider = "missing".into();
    let s = screen(&mut a, 140);
    assert!(!s.contains("Check resets and redemption") && !s.contains("Check usage and reset"), "{s}");
}

#[test]
fn a_provider_on_a_key_shows_nothing() {
    let mut a = app(None);
    a.sync_plan_usage();
    assert!(a.plan_usage.is_none());
    let s = screen(&mut a, 140);
    assert!(!s.contains("5h") && !s.contains('↻'), "{s}");
}

#[test]
fn a_reset_window_leaves_the_bar() {
    let mut a = app(Some("codex"));
    let mut p = plan(37.0, 12.0);
    p.meters[0].resets_at = Some(nexo_core::auth::now() as i64 - 60);
    a.plan_usage = Some(p);
    let s = screen(&mut a, 140);
    assert!(!s.contains("5h 63%") && s.contains("wk 88%"), "{s}");
}

fn xai_plan(used: f64) -> PlanUsage {
    PlanUsage {
        kind: "xai".into(),
        plan: None,
        meters: vec![meter("primary", "wk", used, 10_080, 3 * 86_400)],
        credits: None,
        seen: 0,
    }
}

#[test]
fn a_supergrok_login_shows_what_is_left_in_the_bar_and_in_usage() {
    let mut a = app(Some("xai"));
    a.plan_usage = Some(xai_plan(8.0));
    let s = screen(&mut a, 140);
    assert!(s.contains("wk 92% ↻3d"), "{s}");
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("SuperGrok plan") && s.contains("92% left") && s.contains("resets in 3d"), "{s}");
}

#[test]
fn per_minute_limits_of_a_key_show_in_usage_but_not_in_the_bar() {
    let mut a = app(None);
    let mut limits = xai_plan(0.0);
    limits.kind = "limits:api.example".into();
    limits.meters = vec![Meter {
        slot: "requests".into(),
        label: "req".into(),
        used_pct: 10.0,
        counts: Some((6, 60)),
        window_minutes: None,
        resets_at: None,
        observed_at: Some(nexo_core::auth::now() as i64),
    }];
    a.plan_usage = Some(limits);
    let s = screen(&mut a, 140);
    assert!(!s.contains("req 54/60"), "{s}");
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("api.example rate limits") && s.contains("54/60"), "{s}");
}

#[test]
fn usage_says_so_in_one_line_when_there_is_no_figure() {
    let mut a = app(Some("xai"));
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("no plan or rate-limit figure from p"), "{s}");
    assert!(s.contains("this session"), "{s}");
}

#[test]
fn fast_pace_is_visible_and_conservative() {
    let mut a = app(Some("xai"));
    let mut p = xai_plan(50.0);
    let now = nexo_core::auth::now() as i64;
    // One quarter of the window elapsed, half of its allowance consumed.
    p.seen = now;
    p.meters[0].resets_at = Some(now + 7 * 86_400 * 3 / 4);
    a.plan_usage = Some(p.clone());
    let t = draw(&mut a, 140);
    let rows = rows_of(t.backend().buffer());
    let (y, row) = rows.iter().enumerate().find(|(_, r)| r.contains("wk 50%")).unwrap();
    assert!(row.contains("wk 50% ↻5d6h 󰈸 0% in 1d18h"), "{row}");
    let x = row[..row.find("wk 50%").unwrap()].chars().count() as u16;
    assert_eq!(t.backend().buffer()[(x, y as u16)].fg, Theme::pick("dark").error);
    p.meters[0].observed_at = Some(now - 3601);
    a.plan_usage = Some(p);
    assert!(!screen(&mut a, 140).contains('󰈸'));
}

#[test]
fn codex_multi_window_pace_is_independent_per_slot() {
    let mut a = app(Some("codex"));
    let now = nexo_core::auth::now() as i64;
    let mut p = plan(80.0, 20.0);
    p.meters[0].resets_at = Some(now + 4 * 3600);
    p.meters[1].resets_at = Some(now + 4 * 86400);
    a.plan_usage = Some(p.clone());
    let s = screen(&mut a, 180);
    assert!(s.contains("5h 20% ↻4h 󰈸 0% in 15m") && s.matches('󰈸').count() == 1, "{s}");
    p.meters[0].observed_at = Some(now - 3601);
    a.plan_usage = Some(p);
    assert!(!screen(&mut a, 180).contains('󰈸'));
}

#[test]
fn usage_asks_for_a_fresh_quota_reading() {
    use nexo_tui::quota_refresh::Why;
    let mut a = app(Some("codex"));
    assert_eq!(a.quota.want, None);
    a.run_command(Command::Cost);
    assert_eq!(a.quota.want, Some(Why::Manual));
}

#[test]
fn the_end_of_a_turn_asks_for_a_reading_but_never_replaces_a_manual_one() {
    use nexo_core::agent::{AgentEvent, TurnEnd};
    use nexo_tui::quota_refresh::Why;
    let mut a = app(Some("codex"));
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    assert_eq!(a.quota.want, Some(Why::TurnEnd));
    a.quota.want = Some(Why::Manual);
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    assert_eq!(a.quota.want, Some(Why::Manual));
}

#[test]
fn usage_shows_the_last_figures_marked_while_refreshing_and_with_their_age_on_error() {
    use nexo_tui::quota_refresh::Failure;
    use std::time::Instant;
    let mut a = app(Some("codex"));
    a.plan_usage = Some(plan(37.0, 12.0));
    let now = nexo_core::auth::now() as i64;
    let t = Instant::now();
    a.quota.finish(t, now - 180, "p", Ok(true));
    assert!(a.quota.begin(t + std::time::Duration::from_secs(100), "p", nexo_tui::quota_refresh::Why::Manual));
    a.run_command(Command::Cost);
    let s = screen(&mut a, 140);
    assert!(s.contains("refreshing… (last read 3m ago)") && s.contains("63% left"), "{s}");
    let fail = Failure { message: "HTTP 429".into(), rate_limited: true, retry_after: None };
    a.quota.finish(t, now, "p", Err(fail));
    let s = screen(&mut a, 140);
    assert!(s.contains("read 3m ago · refresh failed: HTTP 429") && s.contains("63% left"), "{s}");
}

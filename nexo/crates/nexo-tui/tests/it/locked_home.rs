//! The home stays locked until a model works, and the sign-in card of the setup.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nexo_core::agent::{AgentCommand, AgentEvent};
use nexo_core::ProviderConfig;
use nexo_tui::modal::setup::{Setup, SetupOut, Step};
use nexo_tui::modal::Modal;
use nexo_tui::theme::Theme;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, event, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

/// A provider that is signed in with a subscription login, and none is saved.
fn codex() -> ProviderConfig {
    let mut c = ProviderConfig::new("openai-chat", "https://codex.example", None);
    c.login = Some("codex".into());
    c
}

fn app(provider: &str, cfg: ProviderConfig) -> App {
    // no credential store of the machine is read
    std::env::set_var("NEXO_AUTH_FILE", "/nonexistent/nexo-test-auth.json");
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: provider.into(),
        model: "m".into(),
        providers: vec![(provider.to_string(), cfg)],
        theme: "dark".into(),
        animations: false,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a
}

fn screen(a: &mut App) -> String {
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer()).join("\n")
}

fn press(a: &mut App, code: KeyCode) {
    event::key(a, KeyEvent::new(code, KeyModifiers::NONE));
}

fn limits(provider: &str, source: &str) -> AgentEvent {
    AgentEvent::ModelLimits {
        provider: provider.into(),
        model: "m".into(),
        pricing: None,
        context_window: None,
        max_output: None,
        source: source.into(),
    }
}

#[test]
fn a_provider_that_is_not_ready_shows_the_card_and_typing_opens_the_setup() {
    let mut a = app("codex", codex());
    assert!(a.locked);
    let s = screen(&mut a);
    assert!(s.contains("Set up a model to start") && s.contains("n e x o"), "{s}");
    press(&mut a, KeyCode::Char('h'));
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "typing opens the setup");
    assert!(a.input.is_empty(), "the draft stays empty");
    a.modal = None;
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "Enter opens it too");
}

#[test]
fn leaving_the_setup_with_esc_keeps_the_card() {
    let mut a = app("codex", codex());
    press(&mut a, KeyCode::Enter);
    press(&mut a, KeyCode::Esc);
    assert!(a.modal.is_none() && a.locked);
    assert!(screen(&mut a).contains("Set up a model to start"));
}

#[test]
fn the_home_opens_when_a_model_works() {
    let mut a = app("codex", codex());
    // the agent starting up on the provider is no choice; a model chosen in the setup is
    a.handle_agent(limits("codex", "catalogue"));
    assert!(a.locked);
    a.handle_agent(AgentEvent::ModelChanged { provider: "codex".into(), model: "m".into() });
    assert!(!a.locked);
    assert!(!screen(&mut a).contains("Set up a model to start"));
    press(&mut a, KeyCode::Char('h'));
    assert!(a.modal.is_none() && !a.input.is_empty(), "the draft takes the text now");
}

#[test]
fn a_ready_provider_shows_the_normal_home_at_once() {
    std::env::set_var("NEXO_T_LOCK_KEY", "k");
    let a = app("deepseek", ProviderConfig::new("openai-chat", "https://api.deepseek.com", Some("NEXO_T_LOCK_KEY")));
    assert!(!a.locked);
    let mut a = a;
    assert!(!screen(&mut a).contains("Set up a model to start"));
}

fn login_setup() -> Setup {
    let mut s = Setup::new(vec![("codex".into(), codex())], vec![], "codex/m");
    s.name = "codex".into();
    s.cfg = codex();
    s.step = Step::Login;
    s
}

fn text(s: &Setup) -> String {
    let (lines, _) = s.lines(80, &Theme::nexo(), 0, false);
    lines
        .iter()
        .map(|l| l.spans.iter().map(|x| x.content.to_string()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_sign_in_card_shows_the_host_and_the_spaced_code_not_the_raw_link() {
    let mut s = login_setup();
    let url = "https://auth.example.com/oauth/device?user_code=ABCD1234&state=0123456789abcdef0123456789abcdef";
    s.busy = Some("waiting for the browser".into());
    s.login_prompt(url.into(), "ABCD-1234".into());
    let t = text(&s);
    assert!(t.contains("open auth.example.com/oauth/device in your browser"), "{t}");
    assert!(!t.contains("user_code") && !t.contains("0123456789abcdef"), "{t}");
    assert!(t.contains("A B C D - 1 2 3 4"), "{t}");
    assert!(t.contains("c copies the link"), "{t}");
    let out = s.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert_eq!(out, SetupOut::Copy(url.into()));
    s.login_prompt(url.into(), String::new());
    assert!(text(&s).contains("open auth.example.com in your browser"), "without a code the host is enough");
}

#[test]
fn a_narrow_sign_in_card_keeps_the_page_and_the_copy_hint_whole() {
    for w in [32, 58, 80] {
        let mut s = login_setup();
        s.busy = Some("waiting for the browser".into());
        s.login_prompt("https://auth.example.com/codex/device?user_code=ABCD1234".into(), "ABCD-1234".into());
        let (lines, _) = s.lines(w, &Theme::nexo(), 0, false);
        for part in ["auth.example.com/codex/device", "c copies the link", "A B C D - 1 2 3 4"] {
            let row = lines.iter().find(|l| l.to_string().contains(part));
            assert!(row.is_some_and(|l| l.width() <= w), "{part:?} is cut at {w} columns: {lines:?}");
        }
    }
}

#[test]
fn a_failed_sign_in_is_one_line_with_what_the_keys_do() {
    let mut s = login_setup();
    s.busy = Some("waiting for the browser".into());
    let out = s.logged_in(Err("the sign-in was refused\nstack of details".into()));
    assert_eq!(out, SetupOut::Nothing);
    let t = text(&s);
    assert!(t.contains("✗ the sign-in was refused") && !t.contains("stack of details"), "{t}");
    assert!(t.contains("Enter retry · Esc back"), "{t}");
}

#[test]
fn a_sign_in_that_worked_says_so_before_moving_on() {
    let mut s = login_setup();
    s.busy = Some("waiting for the browser".into());
    let out = s.logged_in(Ok(()));
    assert!(matches!(out, SetupOut::Send(AgentCommand::Probe { .. })), "{out:?}");
    assert_eq!(s.step, Step::Address);
    assert!(text(&s).contains("✓ signed in to codex"));
}

#[test]
fn no_provider_chosen_opens_on_the_card_without_naming_one() {
    let mut a = app("codex", codex());
    a.opts.provider = String::new();
    a.opts.model = String::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut a = App::new(a.opts.clone(), tx);
    assert!(a.locked);
    let s = screen(&mut a);
    assert!(s.contains("Set up a model to start") && !s.to_lowercase().contains("anthropic"), "{s}");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Setup(_))));
}

#[test]
fn an_agent_on_a_placeholder_neither_names_it_nor_opens_the_home() {
    let mut a = app("codex", codex());
    a.opts.provider = String::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut a = App::new(a.opts.clone(), tx);
    a.handle_agent(limits("anthropic", "catalogue"));
    assert!(a.locked && a.provider.is_empty());
    assert!(!screen(&mut a).to_lowercase().contains("anthropic"));
}

#[test]
fn a_scan_that_answered_before_the_dialog_opened_leaves_no_note() {
    let mut a = app("codex", codex());
    a.handle_agent(AgentEvent::LocalServers { found: vec![] });
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Setup(_))));
    assert!(!screen(&mut a).contains("Looking for Ollama"));
}

fn ollama() -> ProviderConfig {
    ProviderConfig::new("openai-chat", "http://localhost:11434/v1", None)
}

fn type_line(a: &mut App, line: &str) {
    for c in line.chars() {
        press(a, KeyCode::Char(c));
    }
}

#[test]
fn the_first_screen_answers_help_and_esc_comes_back() {
    let mut a = app("codex", codex());
    let s = screen(&mut a);
    assert!(s.contains("? help") && !s.contains("/help commands"), "{s}");
    type_line(&mut a, "/help");
    assert!(a.modal.is_none(), "typing a command opens nothing yet");
    assert!(screen(&mut a).contains("/help"), "the draft is shown");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Help { .. })), "help opens, not the setup");
    press(&mut a, KeyCode::Esc);
    assert!(a.modal.is_none() && a.locked);
    assert!(screen(&mut a).contains("Set up a model to start"));
}

#[test]
fn the_question_mark_opens_help_on_the_first_screen() {
    let mut a = app("codex", codex());
    press(&mut a, KeyCode::Char('?'));
    assert!(matches!(a.modal, Some(Modal::Help { .. })));
}

#[test]
fn a_command_that_needs_a_model_and_a_plain_prompt_open_the_setup() {
    let mut a = app("codex", codex());
    type_line(&mut a, "/compact");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "/compact needs a model");
    a.modal = None;
    assert!(a.input.is_empty());
    type_line(&mut a, "fix the bug");
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "a plain prompt opens the setup");
}

#[test]
fn quit_works_on_the_first_screen() {
    let mut a = app("codex", codex());
    type_line(&mut a, "/quit");
    press(&mut a, KeyCode::Enter);
    assert!(a.should_quit);
}

#[test]
fn a_setting_that_cannot_work_is_named_on_the_locked_home() {
    let local = |protocol: &str, url: &str| ProviderConfig::new(protocol, url, None);
    for (cfg, said) in [
        (local("openai", "http://localhost:1/v1"), ["[providers.local] protocol = \"openai\"", "accepted: anthropic"]),
        (local("openai-chat", ""), ["[providers.local] base_url = \"\" is not an address", "http://localhost:8080/v1"]),
    ] {
        let mut a = app("local", cfg);
        a.handle_agent(AgentEvent::LocalServers { found: vec![] });
        let s = screen(&mut a);
        assert!(a.locked && said.iter().all(|t| s.contains(t)), "{s}");
        assert!(!s.contains("did not answer"), "{s}");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(a.modal, Some(Modal::Setup(_))), "the setup is one key away");
    }
}

#[test]
fn a_chosen_provider_with_no_model_opens_on_the_locked_home() {
    std::env::set_var("NEXO_AUTH_FILE", "/nonexistent/nexo-test-auth.json");
    let (tx, _rx) = mpsc::unbounded_channel();
    let providers = vec![("far".to_string(), ProviderConfig::new("openai-chat", "https://far.example/v1", None))];
    let opts = TuiOptions { provider: "far".into(), providers, animations: false, ..TuiOptions::default() };
    let mut a = App::new(opts, tx);
    a.root = false;
    assert!(a.locked, "nothing can be asked of a provider with no model");
    a.handle_agent(AgentEvent::LocalServers { found: vec![("far".into(), "https://far.example/v1".into())] });
    assert!(a.locked, "a server that answers does not say which model");
    let s = screen(&mut a);
    assert!(s.contains("[providers.far] has no model"), "{s}");
}

#[test]
fn a_chosen_provider_that_did_not_answer_is_named_with_its_address() {
    let mut a = app("ollama", ollama());
    assert!(a.locked);
    a.handle_agent(AgentEvent::LocalServers { found: vec![] });
    let s = screen(&mut a);
    assert!(s.contains("ollama did not answer at http://localhost:11434/v1"), "{s}");
    assert!(s.contains("ollama serve") && s.contains("Enter setup"), "{s}");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "the setup is one key away");
}

#[test]
fn a_command_that_arrives_as_a_paste_stays_a_command_on_the_first_screen() {
    let mut a = app("codex", codex());
    event::handle(&mut a, crossterm::event::Event::Paste("/help".into()));
    assert!(a.modal.is_none() && a.input.full_text() == "/help");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.modal, Some(Modal::Help { .. })));
    press(&mut a, KeyCode::Esc);
    event::handle(&mut a, crossterm::event::Event::Paste("fix it".into()));
    assert!(matches!(a.modal, Some(Modal::Setup(_))), "a pasted prompt opens the setup");
}

#[test]
fn the_first_ctrl_c_on_the_first_screen_says_to_press_it_again() {
    let mut a = app("codex", codex());
    event::key(&mut a, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(screen(&mut a).contains("Ctrl+C again to quit"), "{}", screen(&mut a));
}

#[test]
fn the_setup_keys_and_the_ctrl_c_message_never_touch() {
    for w in [60u16, 70, 80, 100] {
        let mut a = app("codex", codex());
        press(&mut a, KeyCode::Enter);
        event::key(&mut a, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
        draw_frame(&mut t, &mut a).unwrap();
        let rows = rows_of(t.backend().buffer());
        let row = rows.iter().find(|r| r.contains("Ctrl+C again to quit")).expect("the message is on screen");
        let at = row.find("Ctrl+C again to quit").unwrap();
        assert!(row[..at].ends_with("  "), "{w}: the keys touch the message: {row:?}");
    }
}

fn own_server_app() -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    std::env::set_var("NEXO_AUTH_FILE", "/nonexistent/nexo-test-auth.json");
    let (tx, rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "local".into(),
        model: "m".into(),
        providers: vec![("local".to_string(), ProviderConfig::new("openai-chat", "http://127.0.0.1:18731/v1", None))],
        theme: "dark".into(),
        animations: false,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    (a, rx)
}

#[test]
fn a_configured_server_on_this_machine_is_named_in_the_scan_and_unlocks_the_home_when_found() {
    let (mut a, mut rx) = own_server_app();
    assert!(a.locked);
    let Ok(AgentCommand::ScanLocal { own }) = rx.try_recv() else { panic!("a scan") };
    assert_eq!(own, vec![("local".to_string(), "http://127.0.0.1:18731/v1".to_string())]);
    a.handle_agent(AgentEvent::LocalServers { found: vec![("local".into(), "OpenAI-compatible server".into())] });
    assert!(!a.locked);
}

#[test]
fn choosing_the_model_already_in_use_opens_a_locked_home() {
    let (mut a, mut rx) = own_server_app();
    let _ = rx.try_recv();
    assert!(a.locked);
    a.set_model(None, "m".into());
    assert!(!a.locked);
    assert!(matches!(rx.try_recv(), Ok(AgentCommand::SetModel { model, .. }) if model == "m"));
    // another model leaves the home locked until the agent says it changed
    let (mut b, _rx) = own_server_app();
    b.set_model(None, "other".into());
    assert!(b.locked);
}

/// The first screen with nothing configured.
fn no_model() -> App {
    let mut a = app("codex", codex());
    a.opts.provider = String::new();
    a.opts.model = String::new();
    let (tx, _rx) = mpsc::unbounded_channel();
    App::new(a.opts.clone(), tx)
}

#[test]
fn a_request_typed_before_there_is_a_model_waits_in_the_draft() {
    for text in ["why does it fail", "hello", "¿por qué falla?", "为什么失败"] {
        let mut a = no_model();
        type_line(&mut a, text);
        let first = text.split(' ').next().unwrap();
        assert!(a.modal.is_some());
        if text.is_ascii() {
            assert!(screen(&mut a).contains(first), "{text}: read as it is typed, from its first letter");
        }
        press(&mut a, KeyCode::Enter);
        let s = screen(&mut a);
        assert!(s.contains("Your message is kept") && !s.contains('✗'), "{s}");
        assert_eq!(a.input.full_text(), text);
        a.handle_agent(AgentEvent::ModelChanged { provider: "codex".into(), model: "m".into() });
        assert_eq!(a.input.full_text(), text, "there when the model works");
    }
    let mut a = no_model();
    for line in ["fix the test", "and the docs"] {
        type_line(&mut a, line);
        press(&mut a, KeyCode::Enter);
    }
    assert_eq!(a.input.full_text(), "fix the test\nand the docs");
}

#[test]
fn what_can_hold_a_key_is_never_shown_nor_left_in_the_draft() {
    let texts = [
        "export OPENAI_API_KEY=sk-made-up-0123-made-up",
        "my key is Zx81Zx81Zx81Zx81Zx81",
        "sk-made-up-01\n  23-made-up-45",
        "key 'gsk_12ab' ok",
    ];
    for text in texts {
        // pasted on the first screen, pasted into the open setup, and typed by hand
        for how in 0..3 {
            let mut a = no_model();
            if how == 1 {
                a.open_setup();
            }
            match how {
                2 => type_line(&mut a, &text.replace('\n', " ")),
                _ => event::handle(&mut a, crossterm::event::Event::Paste(text.into())),
            }
            let hidden = |s: &str| !["0123", "Zx81Zx", "up-01", "12ab"].iter().any(|k| s.contains(k));
            let s = screen(&mut a);
            assert!(hidden(&s), "{how} {text}: {s}");
            press(&mut a, KeyCode::Enter);
            assert!(hidden(&screen(&mut a)) && a.input.full_text().is_empty(), "{how} {text}");
        }
    }
    // words with nothing like a key in them, pasted: main never kept a paste either
    let mut a = no_model();
    a.open_setup();
    event::handle(&mut a, crossterm::event::Event::Paste("some pasted words".into()));
    press(&mut a, KeyCode::Enter);
    assert!(a.input.full_text().is_empty());
}

//! The run loop: takes the terminal until the person quits or the agent shuts down.

use std::io::Write as _;
use std::time::{Duration, Instant};

use nexo_core::agent::AgentHandle;

use crate::terminal_io::{edit_file, edit_notice, Hangup, Keys};
use crate::{event, frame, hints, inline, terminal, App, TuiOptions};

/// A paste coming as keys, in pieces: its text so far, when the last piece came, and the draft before it.
/// Where the draft takes it, it is shown there piece by piece (the draft put back, the text so far pasted
/// in), so keys a terminal hands over in a burst never sit unseen while the rest of the screen moves.
struct Pasting {
    text: String,
    last: Instant,
    before: Option<crate::input::Draft>,
}

impl Pasting {
    fn new(app: &App) -> Self {
        let draft = app.modal.is_none()
            && app.diffview.is_none()
            && !app.locked
            && !app.search.as_ref().is_some_and(|s| s.focused);
        Pasting { text: String::new(), last: Instant::now(), before: draft.then(|| app.input.snapshot()) }
    }

    fn add(&mut self, app: &mut App, piece: &str) {
        self.text.push_str(piece);
        self.last = Instant::now();
        if let Some(before) = &self.before {
            app.input.put_draft(before.clone());
            app.paste_text(&event::unmark(&self.text));
            app.dirty = true;
        }
    }
}

fn end_paste(app: &mut App, pasting: &mut Option<Pasting>) {
    // a paste the draft took is in it already; elsewhere (the model setup) it lands whole now
    if let Some(Pasting { text, before: None, .. }) = pasting.take() {
        event::handle(app, crossterm::event::Event::Paste(event::unmark(&text)));
    }
}

/// How long one pass of the loop takes agent events before it draws and looks at the keys again.
const DRAIN_BUDGET: Duration = Duration::from_millis(8);

/// Reads the plan of every subscription login the providers use, now and then every ten minutes. A
/// provider on a key, or a login that cannot be read, is skipped without a word: the status bar just
/// shows nothing for it.
async fn refresh_plans(providers: Vec<(String, nexo_core::ProviderConfig)>) {
    loop {
        for (name, cfg) in &providers {
            if let Err(e) = nexo_providers::usage::fetch(name, cfg).await {
                tracing::debug!("plan usage of {name}: {}", e.message);
            }
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

/// The startup splash: under 600 ms, any key ends it (a printable one is handed back to be typed). Read on this
/// thread before the key reader starts, so the two never compete for the terminal.
fn play_splash(term: &mut terminal::Term, app: &App) -> Option<crossterm::event::Event> {
    use crossterm::event::{Event, KeyCode, KeyEventKind};
    use ratatui::layout::{Alignment, Rect};
    use ratatui::widgets::{Clear, Paragraph};
    let t0 = Instant::now();
    loop {
        let ms = t0.elapsed().as_millis() as u64;
        if !crate::fx::splash::alive(ms, false) {
            return None;
        }
        let line = crate::fx::splash::line(ms, &app.theme);
        let drawn = term.terminal.draw(|f| {
            let a = f.area();
            f.render_widget(Clear, a);
            f.render_widget(
                Paragraph::new(line).alignment(Alignment::Center),
                Rect::new(a.x, a.y + a.height / 2, a.width, a.height.min(1)),
            );
        });
        if drawn.is_err() {
            return None;
        }
        let wait = Duration::from_millis(crate::fx::splash::TICK_MS.min(16));
        if crossterm::event::poll(wait).unwrap_or(false) {
            return match crossterm::event::read() {
                Ok(Event::Key(k))
                    if k.kind != KeyEventKind::Release
                        && matches!(k.code, KeyCode::Char(_))
                        && !k.modifiers.contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    Some(Event::Key(k))
                }
                _ => None,
            };
        }
    }
}

/// Takes the terminal until the person quits or the agent shuts down.
pub async fn run(handle: AgentHandle, opts: TuiOptions) -> anyhow::Result<()> {
    run_with_configured_providers(handle, opts, None).await
}

/// Like [`run`], when setup's provider list also includes presets the person has never configured.
pub async fn run_with_configured_providers(
    mut handle: AgentHandle,
    opts: TuiOptions,
    configured: Option<std::collections::BTreeSet<String>>,
) -> anyhow::Result<()> {
    // Drop the report after the terminal, including on early errors.
    let mut frame_report = crate::frame_stats::FrameReport::new(crate::frame_stats::FrameStats::enabled());
    // Inline scrollback is permanent: only the ordered transcript can be flushed there.
    if !terminal::inline() {
        handle.observation.request_preview();
    }
    let mouse = opts.mouse;
    // off the UI thread, before a replay asks for its first highlighted line
    drop(crate::render::code::warm());
    // before raw mode: a SIGTERM while the terminal is asked must end by giving it back
    let mut hangup = Hangup::new();
    let mut term = terminal::Term::enter(mouse)?;
    let mut app = App::new(opts, handle.commands.clone());
    app.quota.configured = configured;
    // the requests sent before, kept between runs (↑ and Ctrl+R reach them)
    app.input.persist_history(nexo_core::paths::data_dir().join("prompt-history.jsonl"));
    app.hint_state = hints::HintState::load(nexo_core::paths::data_dir().join("hints.json"));
    if let Some(first) = app.opts.prompt.take() {
        app.start_with(&first);
    }
    // what is left of each subscription plan: read now and every ten minutes, and on every response
    let plans = tokio::spawn(refresh_plans(app.opts.providers.clone()));
    // the splash: only with motion on, on a terminal, and not when a session is being resumed
    let resuming = app.opts.session_id.is_some() || app.opts.prompt.is_some();
    // a key typed already ends it before it starts
    let on_terminal = std::io::IsTerminal::is_terminal(&std::io::stdout()) && !crate::ground::has_input();
    if crate::fx::splash::wanted(app.opts.animations, on_terminal, resuming) {
        if let Some(key) = play_splash(&mut term, &app) {
            event::handle(&mut app, key);
        }
        app.dirty = true;
    }
    let mut events = Keys::spawn(crate::ground::take_typed());
    let mut pacer = frame::Pacer::new(Instant::now(), app.opts.animations || app.opts.reduced_motion);
    frame_report.draw(|| frame::draw_synced(&mut term.terminal, &mut app))?;
    app.dirty = false;
    // what the window title was built from: the title is rebuilt only when one of these changes
    let mut title_key: Option<(bool, &'static str, String)> = None;
    let mut last_draw = Instant::now();
    let mut noted_session: Option<String> = None;
    let mut tab = crate::tab_progress::Tab::new(app.opts.tab_progress, &|k| std::env::var(k).ok());
    let mut pasting: Option<Pasting> = None;
    let mut paste_rx: Option<tokio::sync::oneshot::Receiver<Result<crate::clipboard::Pasted, String>>> = None;
    // Initial plan usage sync on entry; subsequent syncs run only on usage notifications, ticks, or explicit requests.
    app.quota.observe();
    app.sync_plan_usage();
    loop {
        // an event that comes while the clock rests gets its tick within a frame
        let resting = app.load() == frame::Load::Idle;
        let dirty_before = app.dirty;
        let mut by_event = true;
        let mut by_input = false;
        let mut usage_notified = false;
        let mut preview_arrived = false;
        let wake = {
            let now = Instant::now();
            let paste_deadline = pasting.as_ref().map(|p| p.last + event::PASTE_GAP * 2);
            let project_deadline = app.project_view_interval().map(|interval| now + interval);
            let deadline = paste_deadline.into_iter().chain(project_deadline).min();
            pacer.sleep(now, app.load(), app.dirty, deadline).map(|d| tokio::time::Instant::now() + d)
        };
        // Prioritize keyboard/mouse input over incoming subagent event floods so typing and scrolling stay instant.
        tokio::select! {
            biased;
            ev = events.next() => match ev.inspect(|_| by_input = true) {
                Some(Ok(e)) if event::may_start_paste(&e) && (pasting.is_some() || app.takes_paste()) => {
                    // keys arriving faster than hands type are a paste (terminals without
                    // bracketed paste, the Windows console): gather them, through the pauses
                    // a big one comes with, so their Enters are new lines, not sends.
                    // On Unix (where bracketed paste is enabled), a short 2 ms probe still
                    // catches raw pasted bursts without stalling normal typing by 8 ms per key.
                    let batch = events.paste_batch(e, pasting.is_some()).await;
                    match event::paste_burst(&batch, pasting.is_some()).filter(|_| app.takes_paste()) {
                        Some(text) => {
                            pasting.get_or_insert_with(|| Pasting::new(&app)).add(&mut app, &text);
                            batch
                                .into_iter()
                                .filter(|e| !matches!(e, crossterm::event::Event::Key(_)))
                                .for_each(|e| event::handle(&mut app, e));
                        }
                        None => {
                            end_paste(&mut app, &mut pasting);
                            batch.into_iter().for_each(|e| event::handle(&mut app, e));
                        }
                    }
                }
                Some(Ok(e)) if matches!(e, crossterm::event::Event::Key(_)) => {
                    end_paste(&mut app, &mut pasting);
                    event::handle(&mut app, e);
                }
                Some(Ok(e)) => event::handle(&mut app, e),
                Some(Err(_)) | None => break,
            },
            _ = hangup.wait() => break,
            res = async { paste_rx.as_mut().expect("guarded").await }, if paste_rx.is_some() => {
                paste_rx = None;
                if let Ok(res) = res {
                    app.apply_pasted(res);
                    app.dirty = true;
                    by_input = true;
                }
            }
            said = async { app.voice.as_mut().expect("guarded").next().await }, if app.voice_heard() => {
                app.voice_said(said);
                by_input = true;
            }
            ev = handle.events.recv() => match ev {
                Some(e) => {
                    let preview = app.showing_preview();
                    app.drain_events(e, &mut handle.events, DRAIN_BUDGET);
                    preview_arrived = !preview && app.showing_preview();
                }
                None => break,
            },
            _ = nexo_providers::usage::changed().notified() => {
                usage_notified = true;
                app.quota.observe();
                // The reading can belong to a provider other than the one in the status bar.
                if let Some(crate::modal::Modal::Info(i)) = &mut app.modal {
                    i.measured = None;
                    app.dirty = true;
                }
            }
            _ = async { match wake { Some(t) => tokio::time::sleep_until(t).await, None => std::future::pending().await } } => { by_event = false; }
        }
        term.apply_keys();
        // the panic hook names this session in its resume line (only update global mutex when id changes)
        let cur_resumable = app.resumable_id();
        if noted_session.as_deref() != cur_resumable {
            terminal::note_session(cur_resumable);
            noted_session = cur_resumable.map(str::to_owned);
        }
        if app.should_quit {
            break;
        }
        if let Some(on) = app.mouse_request.take() {
            term.set_mouse(on);
            app.dirty = true;
        }
        if app.paste_request {
            app.paste_request = false;
            if paste_rx.is_none() {
                let (tx, rx) = tokio::sync::oneshot::channel();
                paste_rx = Some(rx);
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(crate::clipboard::paste());
                });
            }
        }
        if app.draft_edit_request || app.edit_request.is_some() {
            app.end_recording();
        }
        if app.draft_edit_request {
            app.draft_edit_request = false;
            let path = nexo_core::paths::cache_dir().join("draft.md");
            let _ = std::fs::create_dir_all(nexo_core::paths::cache_dir());
            let written = std::fs::write(&path, app.input.full_text());
            events.pause(true);
            term.suspend();
            tab.forget();
            let outcome = written.map_err(anyhow::Error::from).and_then(|_| edit_file(&path));
            term.resume()?;
            events.pause(false);
            app.force_clear = true;
            app.dirty = true;
            match outcome.and_then(|_| Ok(std::fs::read_to_string(&path)?)) {
                Ok(text) => {
                    app.input.set_text(text.trim_end_matches('\n'));
                    app.flash("draft from the editor: Enter sends it");
                }
                Err(e) => app.notice(nexo_core::agent::Level::Error, format!("editor: {e}")),
            }
        }
        if let Some(path) = app.edit_request.take() {
            let before = std::fs::read(&path).ok();
            events.pause(true);
            term.suspend();
            tab.forget();
            let outcome = edit_file(&path);
            term.resume()?;
            events.pause(false);
            app.force_clear = true;
            app.dirty = true;
            match outcome {
                Ok(()) => app.notice(
                    nexo_core::agent::Level::Info,
                    edit_notice(&path.display().to_string(), before, std::fs::read(&path).ok()),
                ),
                Err(e) => app.notice(nexo_core::agent::Level::Error, format!("editor: {e}")),
            }
        }
        if terminal::inline() {
            inline::flush(&mut term.terminal, &mut app)?;
        }
        let now = Instant::now();
        if pasting.as_ref().is_some_and(|p| p.last.elapsed() >= event::PASTE_GAP * 2) {
            end_paste(&mut app, &mut pasting);
        }
        // what a key or the mouse changed is drawn at once, not at the next frame of the streaming pace
        if (by_input || preview_arrived) && app.dirty {
            pacer.input();
        }
        if by_event && resting && ((app.dirty && !dirty_before) || app.load() != frame::Load::Idle) {
            pacer.kick();
        }
        app.poll_project_views();
        let t = pacer.tick(now, app.load());
        if t.run {
            app.tick_frame(t.beat);
        }
        if usage_notified || t.run || app.quota.want.is_some() {
            app.sync_plan_usage();
        }
        // Avoid laying out intermediate tails that disappear on the next replay slice.
        // Always draw input, the first preview, the final tail and a periodic progress frame.
        let partial = app.replay_remaining > 0
            && !preview_arrived
            && !by_input
            && !app.in_sub()
            && last_draw.elapsed() < Duration::from_millis(150);
        if pacer.draw(now, app.dirty) && !partial {
            last_draw = now;
            app.dirty = false;
            frame_report.draw(|| frame::draw_synced(&mut term.terminal, &mut app))?;
        }
        let step = if app.busy { crate::fx::spinner::THOUGHT.on_beat(app.spinner, crate::ascii::wanted()) } else { "" };
        if !title_key.as_ref().is_some_and(|(b, st, t)| *b == app.busy && *st == step && *t == app.session_title) {
            let _ = crossterm::execute!(std::io::stdout().lock(), crossterm::terminal::SetTitle(&app.terminal_title()));
            title_key = Some((app.busy, step, app.session_title.clone()));
        }
        // the tab's progress, once nothing waits to be drawn; written only when the state changes
        if !app.dirty {
            let want = crate::tab_progress::wanted(
                app.busy,
                crate::render::blocks::todo_counts(&app.todo),
                app.failed_at,
                Instant::now(),
            );
            let _ = tab.set(&mut std::io::stdout(), want);
        }
    }
    let _ = tab.clear(&mut std::io::stdout());
    // the microphone is let go and the recording deleted before nexo ends
    if let Some(v) = app.voice.take() {
        v.close();
    }
    // the inline mode writes what is left above the live zone, which is then cleared
    if terminal::inline() {
        app.busy = false;
        let _ = inline::flush(&mut term.terminal, &mut app);
        let _ = term.terminal.clear();
    }
    // --no-alt-screen: the screen is cleared and the whole conversation written, so it stays in the scrollback
    let dump = (!terminal::alt_screen() && !terminal::inline()).then(|| {
        let width = crossterm::terminal::size().map(|(w, _)| w).unwrap_or(80);
        inline::scrollback_text(&mut app, width)
    });
    if dump.is_some() {
        use crossterm::{
            cursor::MoveTo,
            terminal::{Clear, ClearType},
        };
        let _ = crossterm::execute!(std::io::stdout(), Clear(ClearType::All), MoveTo(0, 0));
    }
    plans.abort();
    drop(term);
    let hint = app.resume_hint();
    if let Some(text) = dump {
        let _ = writeln!(std::io::stdout(), "{text}");
    }
    if let Some(h) = hint {
        let _ = writeln!(std::io::stdout(), "{h}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut a = App::new(TuiOptions { cwd: ".".into(), ..Default::default() }, tx);
        a.root = false;
        a.locked = false;
        a
    }

    #[test]
    fn keys_gathered_as_a_paste_show_in_the_draft_as_they_come() {
        let mut a = app();
        a.input.insert_paste("say ");
        let mut p = Pasting::new(&a);
        p.add(&mut a, "hel");
        assert_eq!(a.input.text(), "say hel", "the first piece is drawn, not held until the paste ends");
        assert!(a.dirty);
        p.add(&mut a, "lo\nthere");
        assert_eq!(a.input.text(), "say hello\nthere", "its Enters are new lines");
        let mut pasting = Some(p);
        end_paste(&mut a, &mut pasting);
        assert_eq!(a.input.text(), "say hello\nthere", "the end does not paste it twice");
        // a long one folds into one chip, the same chip however many pieces it came in
        let mut p = Pasting::new(&a);
        for n in 1..=6 {
            p.add(&mut a, &format!("row {n}\n"));
        }
        assert_eq!(a.input.text(), "say hello\nthere[Pasted text #1 +6 lines]");
        assert!(a.input.full_text().ends_with("row 1\nrow 2\nrow 3\nrow 4\nrow 5\nrow 6\n"));
    }

    #[test]
    fn paste_clipboard_queues_async_request_and_vision_guard_warns_non_vision_model() {
        let mut a = app();
        a.paste_clipboard();
        assert!(a.paste_request, "Ctrl+V should schedule an async clipboard read");
        a.apply_pasted(Ok(crate::clipboard::Pasted::Text("hello".into())));
        assert_eq!(a.input.text(), "hello");

        let mut cfg = nexo_core::ProviderConfig::new("openai-chat", "https://api.example.com", None);
        cfg.model_overrides
            .insert("text-only".into(), nexo_core::config::ModelOverride { vision: Some(false), ..Default::default() });
        a.opts.providers.push(("demo".into(), cfg));
        a.provider = "demo".into();
        a.model = "text-only".into();
        let png = crate::clipboard::encode_png(1, 1, &[255, 0, 0, 255]).unwrap();
        a.attach_png(&png);
        assert_eq!(a.input.text(), "hello", "non-vision model must not attach pasted image");
        assert!(a.blocks.iter().any(|b| matches!(b, crate::render::blocks::Block::Notice { text, .. } if text.contains("does not support image input"))));
    }
}

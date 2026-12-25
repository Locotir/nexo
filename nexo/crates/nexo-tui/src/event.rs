//! Terminal events (keys, mouse, paste, resize) applied to the app.

use crate::keymap::Action;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use crate::app::{App, WHEEL_LINES};
use crate::input::Edit;
use crate::modal::contains;

/// How long a permission card that just appeared ignores the keys that answer it.
pub const PERMISSION_WAIT: std::time::Duration = std::time::Duration::from_millis(400);

/// How long after a letter the next key still belongs to the same text, and so answers no card.
pub const TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(1000);

/// How long Enter keeps the meaning a message just queued gave it (`Enter again to stop the turn`): it allows nothing.
pub const QUEUED_PAUSE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a click with these modifiers opens the link under the pointer: Ctrl everywhere, and Option on a Mac,
/// where Ctrl+click is a right click that Terminal.app and iTerm2 never pass on.
fn opens_link(mods: KeyModifiers, macos: bool) -> bool {
    mods.contains(KeyModifiers::CONTROL) || (macos && mods.contains(KeyModifiers::ALT))
}

/// A key that typing makes: a character (AltGr's included), Enter, Tab. Esc too, which
/// starts the markers of a bracketed paste that comes as keys.
fn typed(k: &KeyEvent) -> Option<char> {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let alt = k.modifiers.contains(KeyModifiers::ALT);
    if ctrl != alt {
        return None;
    }
    match k.code {
        KeyCode::Char(c) => Some(c),
        KeyCode::Enter => Some('\n'),
        KeyCode::Tab => Some('\t'),
        KeyCode::Esc if k.modifiers.is_empty() => Some('\x1b'),
        _ => None,
    }
}

/// Whether this event may start a paste that comes as keys (a terminal without
/// bracketed paste, the Windows console): the run loop then gathers what follows it.
pub fn may_start_paste(ev: &Event) -> bool {
    matches!(ev, Event::Key(k) if k.kind != KeyEventKind::Release && typed(k).is_some())
}

/// Keys pressed in a batch (releases, which Windows reports, left out).
pub fn presses(batch: &[Event]) -> usize {
    batch.iter().filter(|e| matches!(e, Event::Key(k) if k.kind != KeyEventKind::Release)).count()
}

/// Bracketed paste's markers, which arrive as plain keys where the terminal sends them
/// but crossterm reads key records (the Windows console).
const MARKS: [&str; 2] = ["\x1b[200~", "\x1b[201~"];

/// Keys that came faster than hands type: at least [`PASTE_KEYS`] typed keys (any number
/// right after a paste, whose tail this is) and no other key. That is a paste, and every
/// Enter in it is a new line, never a send. Other events in the batch (the mouse moving)
/// do not count; the run loop handles them apart.
pub fn paste_burst(batch: &[Event], after_paste: bool) -> Option<String> {
    let mut text = String::new();
    for e in batch {
        match e {
            Event::Key(k) if k.kind == KeyEventKind::Release => {}
            Event::Key(k) => text.push(typed(k)?),
            _ => {}
        }
    }
    let marked = text.contains(MARKS[0]);
    // an Esc that is no marker's is a key, not a paste; within a paste it is a marker cut
    // between two pieces, dropped with the rest at its end
    let stray = MARKS.iter().fold(text.clone(), |t, m| t.replace(m, "")).contains('\x1b');
    if text.is_empty() || text == "\x1b" || (stray && !after_paste && !marked) {
        return None;
    }
    (marked || after_paste || unmark(&text).chars().count() >= PASTE_KEYS).then_some(text)
}

/// A paste's text without bracketed paste's markers.
pub fn unmark(text: &str) -> String {
    let mut t = text.to_string();
    for m in MARKS {
        t = t.replace(m, "");
    }
    t.replace('\x1b', "")
}

/// Typed keys within a few milliseconds of each other that make a paste.
pub const PASTE_KEYS: usize = 3;

/// How long the keys of one paste may pause (the Windows console hands a big paste over
/// in pieces) and still be that paste.
pub const PASTE_GAP: std::time::Duration = std::time::Duration::from_millis(150);

pub fn handle(app: &mut App, ev: Event) {
    match ev {
        Event::Key(k) if k.kind != KeyEventKind::Release => {
            app.cut_intro();
            app.stars_input();
            app.last_key = Some(app.now());
            key(app, k);
            app.draft_check();
        }
        Event::Mouse(m) => {
            app.stars_input();
            mouse(app, m);
            app.draft_check();
        }
        Event::Paste(s) => {
            if app.diffview.is_some() {
                return;
            }
            // a card over a draft being written: the paste is the draft's, as the letters are
            if app.draft_has_the_keys() {
                app.stop_countdown();
                app.input.insert_paste(&s);
                app.dirty = true;
                return;
            }
            match &mut app.modal {
                None => {
                    // the search bar has the keys, so it has the paste too: one line, the words kept apart
                    if let Some(bar) = app.search.as_mut().filter(|b| b.focused) {
                        // terminals break lines of a paste with a bare CR
                        let text = s.replace("\r\n", "\n").replace('\r', "\n");
                        bar.query.push_str(&crate::render::wrap::one_line(&text));
                        app.rematch();
                        app.search_first();
                        return;
                    }
                    app.paste_text(&s);
                }
                // a key or an address pasted into the model setup
                Some(crate::modal::Modal::Setup(st)) => {
                    let out = st.paste(&s);
                    app.dirty = true;
                    if let crate::modal::SetupOut::Send(cmd) = out {
                        app.send(cmd);
                    }
                }
                // a message to a session is one line: breaks in what is pasted become spaces
                Some(crate::modal::Modal::Agents(v)) => {
                    v.paste(&s);
                    app.dirty = true;
                }
                // the filter of a picker is one line: line breaks become spaces, the words stay apart
                Some(crate::modal::Modal::Picker(p)) => {
                    p.paste(&s);
                    app.dirty = true;
                }
                // the answer of one's own in a question
                Some(crate::modal::Modal::Question(a)) => {
                    let id = a.q.auto_at_ms.take().map(|_| a.q.id.clone());
                    a.paste(&s);
                    if let Some(id) = id {
                        app.send(nexo_core::agent::AgentCommand::QuestionInteracted { id });
                    }
                    app.dirty = true;
                }
                Some(_) => {}
            }
        }
        Event::FocusGained => app.focus_changed(true),
        Event::FocusLost => app.focus_changed(false),
        Event::Resize(_, _) => {
            // the lines re-wrap: a finished selection no longer maps to the text it covered
            if app.selection.as_ref().is_some_and(|s| !s.dragging) {
                app.selection = None;
            }
            // a terminal may leave cells of the old size on screen (a scrollbar thumb): paint everything again
            app.force_clear = true;
            app.dirty = true;
        }
        _ => {}
    }
}

/// AltGr on Windows comes as Ctrl+Alt with the character it types (`@`, `|`, `#`, `[`, `€` on a Spanish or
/// German layout). A key like that is that character, typed with no Ctrl and no Alt; a letter or a digit
/// with Ctrl+Alt stays a shortcut.
pub fn altgr_char(k: KeyEvent) -> KeyEvent {
    let both = KeyModifiers::CONTROL | KeyModifiers::ALT;
    match k.code {
        KeyCode::Char(c) if k.modifiers.contains(both) && !c.is_ascii_alphanumeric() && !c.is_control() => {
            KeyEvent { modifiers: k.modifiers.difference(both), ..k }
        }
        _ => k,
    }
}

pub fn key(app: &mut App, k: KeyEvent) {
    app.dirty = true;
    // AltGr's characters are text, unless the person bound that very key (`ctrl+alt+/` in the keymap)
    let k = if app.keymap.action(&k).is_none() { altgr_char(k) } else { k };
    let now = app.now();
    // a permission or question dialog takes the keys first; the diff viewer waits under it
    if typed_over_card(app, k, now) || typed_over_trust(app, k, now) {
        return;
    }
    if let Some(m) = &mut app.modal {
        // a permission card that just appeared does not take the keys that answer it: a key meant for
        // what was on screen a moment ago must not allow or deny
        if matches!(m, crate::modal::Modal::Permission(_))
            && app.permission_at.is_some_and(|t| now.saturating_duration_since(t) < PERMISSION_WAIT)
        {
            match k.code {
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('y' | 'Y' | 'n' | 'N' | 'a' | 'A' | '1'..='9') => {
                    // the next letter of the same word is no answer either ("any"); Esc is no letter and only denies
                    if k.code != KeyCode::Esc {
                        app.permission_at = Some(now);
                    }
                    app.flash("a permission just appeared · read it, then answer");
                    return;
                }
                // the arrows were meant for the list or the lines of the draft, and so is the Enter after them
                KeyCode::Up | KeyCode::Down if !app.input.is_empty() => app.permission_at = Some(now),
                _ => {}
            }
        }
        // Ctrl+C where text is typed in a window acts as Esc there: the text and the window stay
        let typing = match m {
            crate::modal::Modal::Agents(a) => a.typing(),
            crate::modal::Modal::Setup(s) => s.typing(),
            _ => false,
        };
        if typing && app.keymap.action(&k) == Some(Action::Cancel) {
            let out = m.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            app.modal_out(out);
            return;
        }
        // Ctrl+C is never swallowed by a dialog: a permission is denied, a question left
        // unanswered, any other dialog closed; then it acts as at the prompt (stop, arm quit)
        if app.keymap.action(&k) == Some(Action::Cancel) {
            let waits = matches!(
                m,
                crate::modal::Modal::Permission(_) | crate::modal::Modal::Question(_) | crate::modal::Modal::Trust(_)
            );
            if waits {
                let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
                let mut out = m.key(esc);
                if out == crate::modal::ModalOut::Nothing {
                    // a question being typed into leaves the text box first
                    out = m.key(esc);
                }
                app.modal_out(out);
            } else {
                app.modal_out(crate::modal::ModalOut::Close);
            }
            return app.ctrl_c();
        }
        // an Esc that closes a window is the start of the way back: the next quick presses stop there
        let depth = app.back.len();
        let id =
            if let crate::modal::Modal::Question(a) = m { a.q.auto_at_ms.take().map(|_| a.q.id.clone()) } else { None };
        let out = m.key(k);
        if let Some(id) = id {
            app.send(nexo_core::agent::AgentCommand::QuestionInteracted { id });
        }
        app.modal_out(out);
        if k.code == KeyCode::Esc && (app.modal.is_none() || app.back.len() < depth) {
            app.stepped_back_at = Some(app.now());
        }
        return;
    }
    if app.diffview.is_some() {
        return app.diffview_key(k);
    }
    if crate::palette_key::is_palette_key(&k, cfg!(target_os = "macos")) {
        return app.palette_key();
    }
    // no model works yet: Enter or any text opens the setup instead of filling the draft
    // (a draft that starts with `/` is a command being typed: `/help` works here, see submit)
    if app.locked && !app.input.full_text().starts_with('/') {
        let plain = !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match k.code {
            // `/` opens the commands window as usual, `?` is help
            KeyCode::Char('/') if plain => {}
            KeyCode::Char('?') if plain => return app.run_command(crate::commands::Command::Help),
            KeyCode::Char(c) if plain => {
                app.open_setup();
                // the key that opened it is the first of what is being typed
                if let Some(crate::modal::Modal::Setup(s)) = &mut app.modal {
                    if s.step == crate::modal::setup::Step::Start && !c.is_whitespace() {
                        s.key(k);
                    }
                }
                return;
            }
            KeyCode::Enter => return app.open_setup(),
            _ => {}
        }
    }
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    let page = app.transcript_area.height.saturating_sub(1).max(1) as i32;
    // a key a tip names, once used, is never named again
    if let Some(a) = app.keymap.action(&k) {
        app.hint_state.used_action(a);
    }
    if k.code == KeyCode::Char('@') && !ctrl {
        app.hint_state.used_tip(crate::hints::Tip::Files);
    }
    match app.keymap.action(&k) {
        Some(Action::Cancel) if app.discard_voice() => return,
        Some(Action::Cancel) => return app.ctrl_c(),
        Some(Action::Quit) if app.input.is_empty() => return app.ctrl_d(),
        Some(Action::Search) => return app.open_search(),
        Some(Action::FoldAll) => return app.fold_all(),
        Some(Action::Reasoning) => return app.toggle_reasoning(),
        Some(Action::Interpreted) => return app.toggle_interpreted(),
        Some(Action::CopyLast) => return app.copy_last(false),
        Some(Action::History) => return app.open_history_search(),
        Some(Action::Paste) => return app.paste_clipboard(),
        Some(Action::Editor) => {
            app.draft_edit_request = true;
            return;
        }
        Some(Action::Files) => return app.toggle_files(app.term_width),
        Some(Action::Diff) => return app.open_diffview(),
        Some(Action::Curated) => return app.cycle_curated(),
        Some(Action::Voice) => return app.run_command(crate::commands::Command::Voice),
        // while the turn waits for sub-agents, they go to the background and the chat is free
        Some(Action::Detach) if app.busy => return app.send(nexo_core::agent::AgentCommand::Detach),
        Some(Action::Redraw) => {
            app.force_clear = true;
            return;
        }
        Some(Action::PageUp) if app.palette.is_none() => return app.scroll_by(-page),
        Some(Action::PageDown) if app.palette.is_none() => return app.scroll_by(page),
        Some(Action::Help) => return app.run_command(crate::commands::Command::Help),
        // the mode, as long as no card is selected (then it walks the cards back)
        Some(Action::Mode) if app.selected.is_none() && app.palette.is_none() => return app.cycle_mode(),
        _ => {}
    }
    if k.code == KeyCode::Esc {
        // the commands window opened by its key: Esc gives the draft back
        if app.kept_draft.is_some() {
            return app.give_draft_back();
        }
        // the quick presses after it stop there, as after an Esc that closed a window
        if app.palette.is_none() && app.discard_voice() {
            app.stepped_back_at = Some(now);
            return;
        }
        // with the vim keys, Esc first leaves insert mode
        if app.palette.is_none() && app.input.vim_escape() {
            return;
        }
        return app.esc();
    }
    if app.search.as_ref().is_some_and(|s| s.focused) {
        search_key(app, k);
        return;
    }
    if app.palette.is_some() {
        match k.code {
            KeyCode::Up => {
                if let Some(p) = &mut app.palette {
                    p.up();
                }
                return;
            }
            KeyCode::Down => {
                if let Some(p) = &mut app.palette {
                    p.down();
                }
                return;
            }
            KeyCode::PageUp | KeyCode::PageDown => {
                if let Some(p) = &mut app.palette {
                    p.page(k.code == KeyCode::PageDown);
                }
                return;
            }
            KeyCode::Tab => return app.palette_accept(false),
            KeyCode::Enter => {
                // a Files picker with nothing to pick has no use for Enter: the line goes out
                let is_files = app
                    .palette
                    .as_ref()
                    .is_some_and(|p| p.kind == crate::palette::PaletteKind::Files && p.current().is_some());
                return app.palette_accept(!is_files);
            }
            _ => {}
        }
    }
    if k.code == KeyCode::Enter && k.modifiers.is_empty() && app.voice_enter() {
        return;
    }
    // a block picked with a click or Shift+↑ takes the arrows even over a draft: ↑ ↓ walk
    // the blocks, → opens and ← folds the selected one; typing lets it go
    if app.selected.is_some() && app.palette.is_none() && !ctrl {
        match k.code {
            KeyCode::Up | KeyCode::Down => return app.select_step(k.code == KeyCode::Down),
            KeyCode::Right => return app.open_selected(true),
            KeyCode::Left => return app.open_selected(false),
            _ => {}
        }
    }
    // Tab or → on an empty draft that shows a suggested message takes it; with none shown each keeps its own use
    if matches!(k.code, KeyCode::Right | KeyCode::Tab)
        && !ctrl
        && !shift
        && !k.modifiers.contains(KeyModifiers::ALT)
        && app.accept_suggestion()
    {
        return;
    }
    if app.input.is_empty() {
        match k.code {
            KeyCode::Home => return app.scroll_to_top(),
            KeyCode::End => return app.scroll_to_end(),
            KeyCode::Tab => return app.select_next(true),
            KeyCode::BackTab if app.selected.is_some() => return app.select_next(false),
            KeyCode::Char('?') => return app.run_command(crate::commands::Command::Help),
            KeyCode::Char('n') if app.search.is_some() => return app.search_jump(!shift),
            KeyCode::Char('N') if app.search.is_some() => return app.search_jump(false),
            // ↑ with requests queued takes the last one back into the draft to edit it
            KeyCode::Up
                if !shift && !ctrl && app.selected.is_none() && !app.in_sub() && !app.queued_msgs.is_empty() =>
            {
                let last = app.queued_msgs.len() - 1;
                return app.unqueue(last);
            }
            // the blocks of the transcript: Shift+↑ steps in at the last one
            KeyCode::Up if shift && app.selected.is_none() => return app.select_last(),
            _ => {}
        }
    }
    // typing goes to the draft, and the selected block is let go
    if app.selected.is_some() && matches!(k.code, KeyCode::Char(_)) && !ctrl {
        app.selected = None;
    }
    // → or Tab at the end of a word that shows a ghost takes it (a picked block and the palette had the key
    // above); with no ghost shown each keeps its own use
    if matches!(k.code, KeyCode::Right | KeyCode::Tab)
        && !ctrl
        && !shift
        && !k.modifiers.contains(KeyModifiers::ALT)
        && app.selected.is_none()
        && app.palette.is_none()
    {
        if let Some(s) = app.complete_suffix() {
            app.input.accept_complete(&s);
            return app.refresh_palette();
        }
    }
    if matches!(k.code, KeyCode::Char(_)) && !ctrl && !k.modifiers.contains(KeyModifiers::ALT) {
        app.card_keys.typed_at = Some(now);
    }
    match app.input.key(k) {
        // a held Enter (kind Repeat) on an empty draft with a request queued never stops the turn: it only renews the
        // wait that the next deliberate Enter is measured from
        Edit::Submit
            if k.kind == KeyEventKind::Repeat
                && app.input.is_empty()
                && app.busy
                && app.queued > 0
                && !app.in_sub() =>
        {
            app.queued_at = Some(app.now());
        }
        Edit::Submit => app.submit(),
        Edit::Changed => app.refresh_palette(),
        // a recalled history entry: the palette stays shut so the next Up keeps browsing
        Edit::Recalled => {}
        Edit::Ignored => {}
        Edit::Notice(msg) => app.flash(&msg),
    }
}

/// The keys of a text being written while a permission or a question is open. Whether the key was taken.
///
/// The draft has the keys when it held text as the card opened, and from the second letter that is no answer on:
/// then no key allows or sends anything, and `↓` gives them to the card (the card says it). Otherwise the card has
/// them, except an answer key within a moment of a letter: that is the same text.
fn typed_over_card(app: &mut App, k: KeyEvent, now: std::time::Instant) -> bool {
    use crate::modal::Modal;
    let question = match &app.modal {
        Some(Modal::Permission(_)) => false,
        Some(Modal::Question(a)) if app.card_keys.writing || !a.writing() => true,
        _ => return false,
    };
    // with Ctrl or Alt it is no text; the card leaves those alone too, and Ctrl+C keeps its use
    if k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        // Alt+] begins an answer of the terminal that nobody waits for any more: the digits after it allow nothing
        if matches!(k.code, KeyCode::Char(_)) && k.modifiers.contains(KeyModifiers::ALT) {
            app.card_keys.typed_at = Some(now);
        }
        return false;
    }
    // whatever the key does, the person is there
    app.stop_countdown();
    if app.card_keys.writing {
        match k.code {
            KeyCode::Down => {
                app.card_keys = Default::default();
                app.card_keys.answering = true;
                app.permission_at = Some(now);
            }
            KeyCode::Enter => app.flash("nothing sent · ↓ to answer first"),
            KeyCode::Char(_)
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End => {
                // a list of commands open under the card would be of the draft as it was
                app.palette = None;
                app.input.key(k);
            }
            KeyCode::Tab | KeyCode::BackTab => {}
            _ => return false,
        }
        return true;
    }
    let queued = app.queued > 0 && app.queued_at.is_some_and(|t| now.saturating_duration_since(t) < QUEUED_PAUSE);
    let same_text = app.card_keys.typed_at.is_some_and(|t| now.saturating_duration_since(t) < TYPING_PAUSE);
    if !same_text {
        app.card_keys.held.clear();
    }
    let answers = |c: char| match question {
        true => matches!(c, '1'..='9' | 'j' | 'k' | ' '),
        false => matches!(c, 'y' | 'Y' | 'n' | 'N' | 'a' | 'A' | '1'..='9' | 'j' | 'k'),
    };
    match k.code {
        KeyCode::Char(c) if same_text || !answers(c) => {
            app.card_keys.held.push(c);
            if answers(c) {
                app.flash("you were typing · read it, then answer");
            } else {
                app.card_keys.typed_at = Some(now);
            }
            // one letter can be a slip; two are a message, and it goes on in the draft
            if app.card_keys.held.chars().filter(|c| !answers(*c)).count() >= 2 {
                let held = std::mem::take(&mut app.card_keys.held);
                app.input.insert_paste(&held);
                app.card_keys.writing = true;
                app.card_keys.answering = false;
            }
            true
        }
        KeyCode::Enter if same_text || queued => {
            app.flash("you were typing · read it, then answer");
            true
        }
        _ => false,
    }
}

/// A key typed before the question about trusting the folder could be read, or in the middle of a word: it answers
/// nothing. Whether the key was taken.
fn typed_over_trust(app: &mut App, k: KeyEvent, now: std::time::Instant) -> bool {
    if !matches!(app.modal, Some(crate::modal::Modal::Trust(_))) || k.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let within = |t: Option<std::time::Instant>, d| t.is_some_and(|t| now.saturating_duration_since(t) < d);
    let new = within(app.permission_at, PERMISSION_WAIT);
    let same_text = within(app.card_keys.typed_at, TYPING_PAUSE);
    let taken = match k.code {
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::ALT) || !"yYnN12jk".contains(c) => {
            app.card_keys.typed_at = Some(now);
            return true;
        }
        KeyCode::Char(_) | KeyCode::Enter => new || same_text,
        KeyCode::Esc => new,
        _ => false,
    };
    if taken {
        if new {
            app.permission_at = Some(now);
        }
        app.flash("a question just appeared · read it, then answer");
    }
    taken
}

fn search_key(app: &mut App, k: KeyEvent) {
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    match k.code {
        KeyCode::Enter if app.open_race_search_hit() => {}
        KeyCode::Enter | KeyCode::Down => app.search_jump(!shift && k.code != KeyCode::Up),
        KeyCode::Up => app.search_jump(false),
        KeyCode::Char('n') if ctrl => app.search_jump(true),
        KeyCode::Char('p') if ctrl => app.search_jump(false),
        KeyCode::Tab => {
            if let Some(s) = &mut app.search {
                s.focused = false;
            }
        }
        KeyCode::Backspace => {
            if let Some(s) = &mut app.search {
                s.query.pop();
            }
            app.rematch();
            app.search_first();
        }
        KeyCode::Char('u') if ctrl => {
            if let Some(s) = &mut app.search {
                s.query.clear();
            }
            app.rematch();
        }
        KeyCode::Char(c) if !ctrl => {
            if let Some(s) = &mut app.search {
                s.query.push(c);
            }
            app.rematch();
            app.search_first();
        }
        _ => {}
    }
}

pub fn mouse(app: &mut App, m: MouseEvent) {
    // Every mouse event carries the current position, including drag and release.
    app.pointer_pos = Some((m.column, m.row));
    if app.modal.is_none() && app.diffview.is_some() {
        if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) && app.modal_outside_click(m.column, m.row) {
            app.dirty = true;
            return;
        }
        return app.diffview_mouse(m);
    }
    // The positions of the display-only tail cannot name blocks in the real replay.
    if app.showing_preview() && app.palette.is_none() && contains(app.transcript_area, m.column, m.row) {
        match m.kind {
            MouseEventKind::ScrollUp => app.scroll_by(-(WHEEL_LINES as i32)),
            MouseEventKind::ScrollDown => app.scroll_by(WHEEL_LINES as i32),
            _ => {}
        }
        return;
    }
    match m.kind {
        MouseEventKind::ScrollUp => {
            if let Some(md) = &mut app.modal {
                md.scroll_by(-(WHEEL_LINES as i32));
                app.dirty = true;
            } else if let Some(p) = &mut app.palette {
                p.up();
                app.dirty = true;
            } else {
                app.scroll_by(-(WHEEL_LINES as i32));
                app.extend_after_scroll();
                app.pointer_moved(m.column, m.row);
            }
        }
        MouseEventKind::ScrollDown => {
            if let Some(md) = &mut app.modal {
                md.scroll_by(WHEEL_LINES as i32);
                app.dirty = true;
            } else if let Some(p) = &mut app.palette {
                p.down();
                app.dirty = true;
            } else {
                app.scroll_by(WHEEL_LINES as i32);
                app.extend_after_scroll();
                app.pointer_moved(m.column, m.row);
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if app.editor_drag {
                app.editor_drag_to(m.column, m.row);
                return;
            }
            if app.bar_drag_to(m.row) {
                return;
            }
            if app.modal.is_none() && app.palette.is_none() {
                app.drag_to(m.column, m.row);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            app.pointer_moved(m.column, m.row);
            if app.editor_drag {
                app.editor_release();
                return;
            }
            if app.bar_release() {
                return;
            }
            if app.modal.is_none() && app.palette.is_none() {
                app.release_at(m.column, m.row);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            app.dirty = true;
            if app.modal.is_some() && app.bar_press(m.column, m.row) {
                return;
            }
            if app.modal_outside_click(m.column, m.row) {
                return;
            }
            if let Some(md) = &mut app.modal {
                let rows = app.picker_rows.clone();
                let id = if let crate::modal::Modal::Question(a) = md {
                    if rows.iter().any(|(r, _)| contains(*r, m.column, m.row)) {
                        a.q.auto_at_ms.take().map(|_| a.q.id.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };
                let out = md.click(m.column, m.row, &rows);
                if let Some(id) = id {
                    app.send(nexo_core::agent::AgentCommand::QuestionInteracted { id });
                }
                app.modal_out(out);
                return;
            }
            if app.palette.is_some() {
                if let Some((_, i)) = app.palette_rows.iter().find(|(r, _)| contains(*r, m.column, m.row)) {
                    let i = *i;
                    // a Files picker with nothing to pick has no use for Enter: the line goes out
                    let is_files = app
                        .palette
                        .as_ref()
                        .is_some_and(|p| p.kind == crate::palette::PaletteKind::Files && p.current().is_some());
                    if let Some(p) = &mut app.palette {
                        p.selected = i.min(p.len().saturating_sub(1));
                    }
                    app.palette_accept(!is_files);
                    return;
                }
            }
            if app.palette.is_none() && app.bar_press(m.column, m.row) {
                return;
            }
            // the "new below" pill goes to the end
            if app.palette.is_none() && app.unseen() > 0 && contains(app.pill, m.column, m.row) {
                app.scroll_to_end();
                return;
            }
            // a queued row takes that request back into the draft; a piece of the keys row opens its view
            if app.palette.is_none() {
                if let Some((_, i)) = app.queue_rows.iter().find(|(r, _)| contains(*r, m.column, m.row)) {
                    let i = *i;
                    return app.unqueue(i);
                }
                if contains(app.todo_area, m.column, m.row) {
                    return app.open_todo();
                }
                if let Some((_, h)) = app.hint_hits.iter().find(|(r, _)| contains(*r, m.column, m.row)) {
                    let h = *h;
                    return app.open_hint(h);
                }
            }
            // the status bar: each piece with an action runs it; a separator or empty space does nothing
            if m.row == app.status_row && app.palette.is_none() {
                use crate::app::StatusHit;
                use crate::commands::Command;
                let cmd = match app.status_hit(m.column) {
                    Some(StatusHit::Model) => Command::Model(None),
                    Some(StatusHit::Effort) => Command::Effort(None),
                    Some(StatusHit::Fast) => Command::Fast(None),
                    Some(StatusHit::Mode) => Command::Permissions(None),
                    Some(StatusHit::Cost) => Command::Cost,
                    // the goal opens its own window
                    Some(StatusHit::Goal) => {
                        app.open_goal();
                        return;
                    }
                    // the to-do count opens the list
                    Some(StatusHit::Todo) => {
                        app.open_todo();
                        return;
                    }
                    Some(StatusHit::Gauge) => Command::Context,
                    // a separator or an empty part of the row: nothing to do
                    None => return,
                };
                app.run_command(cmd);
                return;
            }
            // the editor's text: a click puts the cursor there, a drag selects and copies
            if app.modal.is_none()
                && app.palette.is_none()
                && !app.input.is_empty()
                && contains(app.editor_area, m.column, m.row)
            {
                app.editor_press(m.column, m.row);
                return;
            }
            // Ctrl+click (Option+click on a Mac, where Ctrl+click is a right click) on a link opens it; elsewhere the
            // click is a free selection as before
            if opens_link(m.modifiers, cfg!(target_os = "macos")) && app.modal.is_none() && app.palette.is_none() {
                if let Some(url) = app.link_at(m.column, m.row) {
                    crate::links::open(&url);
                    return;
                }
            }
            // a fold toggles when the button comes up without a drag (`release_at`)
            app.press_free = m.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::CONTROL);
            app.press_at(m.column, m.row);
        }
        // a middle click in the editor pastes the PRIMARY selection (what a terminal does on its own when the mouse
        // is not captured); over a window or the command list it does nothing
        MouseEventKind::Down(MouseButton::Middle) => {
            if app.modal.is_none() && app.palette.is_none() && contains(app.editor_area, m.column, m.row) {
                app.paste_primary_at(m.column, m.row);
            }
        }
        MouseEventKind::Moved => {
            if let Some(md) = &mut app.modal {
                if md.hover(m.column, m.row) {
                    app.dirty = true;
                }
            }
            app.pointer_moved(m.column, m.row);
        }
        _ => {}
    }
}

#[cfg(test)]
mod link_click_tests {
    use super::*;

    #[test]
    fn option_click_opens_a_link_on_a_mac_only() {
        assert!(opens_link(KeyModifiers::CONTROL, false) && opens_link(KeyModifiers::CONTROL, true));
        assert!(opens_link(KeyModifiers::ALT, true));
        assert!(!opens_link(KeyModifiers::ALT, false), "Alt+drag stays a free selection elsewhere");
        assert!(!opens_link(KeyModifiers::NONE, true));
    }
}

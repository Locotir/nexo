use super::*;

impl Modal {
    pub fn permission(req: PermissionRequest) -> Modal {
        Modal::Permission(Box::new(Permission {
            req,
            scroll: 0,
            buttons: Vec::new(),
            rules_shown: usize::MAX,
            rules_gated: false,
            rules_open: false,
            body_cache: [None, None],
        }))
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Modal::Permission(p) => Some(&p.req.id),
            Modal::Question(a) => Some(&a.q.id),
            _ => None,
        }
    }

    pub fn question(q: Question) -> Modal {
        Modal::Question(Box::new(Ask::new(q)))
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        if let Modal::Picker(p) = self {
            p.fresh = 0;
        }
        match self {
            Modal::Question(a) => a.key(key),
            Modal::Permission(p) => {
                let id = p.req.id.clone();
                let rules = p.req.suggested_rules.clone();
                // a key with Ctrl or Alt, or Shift+Enter, is another key: it allows and denies nothing
                if !crate::modal::plain(&key) {
                    return ModalOut::Nothing;
                }
                let answer = |decision: PermissionDecision| ModalOut::Permission { id: id.clone(), decision };
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => answer(PermissionDecision::Allow),
                    KeyCode::Char('a') => {
                        // quiet: the first `a` shows the rules, the next `a` (or a digit) picks one
                        if p.rules_gated && !p.rules_open && !rules.is_empty() {
                            p.rules_open = true;
                            return ModalOut::Nothing;
                        }
                        let rule = rules.first().cloned().unwrap_or_else(|| p.req.tool.clone());
                        answer(PermissionDecision::AllowAlways { rule, persist: false })
                    }
                    KeyCode::Char('A') => {
                        let rule = rules.first().cloned().unwrap_or_else(|| p.req.tool.clone());
                        answer(PermissionDecision::AllowAlways { rule, persist: true })
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        answer(PermissionDecision::Deny { reason: None })
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                        let i = c.to_digit(10).unwrap_or(1) as usize - 1;
                        match rules.get(i).filter(|_| i < p.rules_shown) {
                            Some(rule) => {
                                answer(PermissionDecision::AllowAlways { rule: rule.clone(), persist: false })
                            }
                            None => ModalOut::Nothing,
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        p.scroll = p.scroll.saturating_sub(1);
                        ModalOut::Nothing
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        p.scroll += 1;
                        ModalOut::Nothing
                    }
                    KeyCode::PageUp => {
                        p.scroll = p.scroll.saturating_sub(10);
                        ModalOut::Nothing
                    }
                    KeyCode::PageDown => {
                        p.scroll += 10;
                        ModalOut::Nothing
                    }
                    _ => ModalOut::Nothing,
                }
            }
            Modal::Picker(p) => match key.code {
                // a delete asks twice: the first press marks the row, the second removes it
                KeyCode::Delete | KeyCode::Char('d')
                    if p.kind == PickKind::Session
                        && (key.code == KeyCode::Delete || key.modifiers.contains(KeyModifiers::CONTROL)) =>
                {
                    let Some(v) = p.current().map(|it| it.value.clone()) else { return ModalOut::Nothing };
                    if p.armed.as_deref() == Some(v.as_str()) {
                        p.armed = None;
                        p.remove(&v);
                        return ModalOut::Send(nexo_core::agent::AgentCommand::DeleteSession { id: v });
                    }
                    p.armed = Some(v);
                    ModalOut::Nothing
                }
                KeyCode::Esc if p.armed.is_some() => {
                    p.armed = None;
                    ModalOut::Nothing
                }
                KeyCode::Esc => ModalOut::Close,
                KeyCode::Char(' ') if p.multi && !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.toggle();
                    ModalOut::Nothing
                }
                KeyCode::Enter | KeyCode::Tab if p.kind == PickKind::Project && p.multi => {
                    if !p.ticked.is_empty() || p.touched {
                        ModalOut::PickMany { kind: p.kind, values: p.ticked.clone() }
                    } else if let Some(v) = p.current().map(|it| it.value.clone()) {
                        ModalOut::PickMany { kind: p.kind, values: vec![v] }
                    } else {
                        ModalOut::Close
                    }
                }
                KeyCode::Enter | KeyCode::Tab if p.multi && !p.ticked.is_empty() => {
                    ModalOut::PickMany { kind: p.kind, values: p.ticked.clone() }
                }
                // rewinding drops the turns after the message: the first Enter asks, the second rewinds
                KeyCode::Enter if p.kind == PickKind::Rewind => {
                    let Some(v) = p.current().map(|it| it.value.clone()) else { return ModalOut::Close };
                    if p.armed.as_deref() == Some(v.as_str()) {
                        return ModalOut::Pick { kind: p.kind, value: v };
                    }
                    p.armed = Some(v);
                    ModalOut::Nothing
                }
                KeyCode::Enter | KeyCode::Tab => match p.current() {
                    Some(it) => ModalOut::Pick { kind: p.kind, value: it.value.clone() },
                    None => ModalOut::Close,
                },
                KeyCode::Up => {
                    if !p.ranked.is_empty() {
                        p.selected = (p.selected + p.ranked.len() - 1) % p.ranked.len();
                    }
                    ModalOut::Nothing
                }
                KeyCode::Down => {
                    if !p.ranked.is_empty() {
                        p.selected = (p.selected + 1) % p.ranked.len();
                    }
                    ModalOut::Nothing
                }
                KeyCode::Backspace => {
                    p.query.pop();
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.query.clear();
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.query.push(c);
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
            Modal::Setup(s) => s.key(key).into(),
            Modal::Agents(a) => a.key(key),
            Modal::Jobs(j) => j.key(key),
            Modal::Todo(t) => t.key(key),
            Modal::Mcp(m) => m.key(key),
            Modal::Chrome(c) => c.key(key, std::time::Instant::now()),
            Modal::Goal(g) => g.key(key),
            Modal::Sent(v) => v.key(key),
            Modal::Work(v) => v.key(key),
            Modal::Worktree(v) => v.key(key),
            Modal::Trust(t) => t.key(key),
            Modal::Info(i) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => ModalOut::Close,
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                    i.next(1);
                    ModalOut::Nothing
                }
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                    i.next(-1);
                    ModalOut::Nothing
                }
                KeyCode::Char(c @ '1'..='3') => {
                    i.set_tab(c as usize - '1' as usize);
                    ModalOut::Nothing
                }
                // the days the usage tab's insights cover
                KeyCode::Char(c)
                    if i.tab == 1
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && Period::from_key(c).is_some() =>
                {
                    i.period = Period::from_key(c).unwrap_or(i.period);
                    ModalOut::Nothing
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    i.scroll = i.scroll.saturating_sub(1);
                    ModalOut::Nothing
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    i.scroll += 1;
                    ModalOut::Nothing
                }
                KeyCode::PageUp => {
                    i.scroll = i.scroll.saturating_sub(10);
                    ModalOut::Nothing
                }
                KeyCode::PageDown => {
                    i.scroll += 10;
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
            Modal::Help { scroll, query } => match key.code {
                // the first Esc takes back what was typed, the next one closes
                KeyCode::Esc if !query.is_empty() => {
                    query.clear();
                    *scroll = 0;
                    ModalOut::Nothing
                }
                KeyCode::Esc => ModalOut::Close,
                KeyCode::Char('?') if query.is_empty() => ModalOut::Close,
                KeyCode::Up => {
                    *scroll = scroll.saturating_sub(1);
                    ModalOut::Nothing
                }
                KeyCode::Down => {
                    *scroll += 1;
                    ModalOut::Nothing
                }
                KeyCode::Backspace => {
                    query.pop();
                    *scroll = 0;
                    ModalOut::Nothing
                }
                // anything typed narrows the list: keys and commands whose name or text hold it
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    *scroll = 0;
                    ModalOut::Nothing
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(HELP_PAGE);
                    ModalOut::Nothing
                }
                KeyCode::PageDown => {
                    *scroll += HELP_PAGE;
                    ModalOut::Nothing
                }
                KeyCode::Home => {
                    *scroll = 0;
                    ModalOut::Nothing
                }
                // the painter cuts the offset to the end
                KeyCode::End => {
                    *scroll = usize::MAX / 2;
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
        }
    }

    /// A click at (x, y): buttons of a permission dialog, rows of a picker.
    pub fn click(&mut self, x: u16, y: u16, rows: &[(Rect, usize)]) -> ModalOut {
        match self {
            Modal::Permission(p) => {
                let hit = p.buttons.iter().find(|(r, _)| contains(*r, x, y)).map(|(_, k)| *k);
                match hit {
                    Some(k) => self.key(KeyEvent::new(KeyCode::Char(k), KeyModifiers::NONE)),
                    None => ModalOut::Nothing,
                }
            }
            Modal::Question(a) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    a.selected = *i;
                    if a.q.multi && *i < a.q.options.len() {
                        a.picked[*i] = !a.picked[*i];
                        return ModalOut::Nothing;
                    }
                    return a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                ModalOut::Nothing
            }
            Modal::Picker(p) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    p.selected = *i;
                    // where many can be ticked, a click ticks the row and Enter takes the ticked ones
                    if p.multi {
                        p.toggle();
                        return ModalOut::Nothing;
                    }
                    return self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                ModalOut::Nothing
            }
            Modal::Setup(s) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => s.click_row(*i).into(),
                None => ModalOut::Nothing,
            },
            Modal::Trust(t) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => {
                    t.selected = *i;
                    t.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                }
                None => ModalOut::Nothing,
            },
            // a row of a command runs it (inserts it when it needs an argument); anywhere else closes
            Modal::Help { .. } => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => ModalOut::Command(crate::commands::COMMANDS[*i].name.to_string()),
                None => ModalOut::Close,
            },
            Modal::Agents(a) => a.click(x, y),
            Modal::Jobs(j) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    return j.click_row(*i);
                }
                ModalOut::Nothing
            }
            Modal::Todo(t) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => t.click_row(*i),
                None => ModalOut::Nothing,
            },
            Modal::Mcp(m) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    m.click_row(*i);
                }
                ModalOut::Nothing
            }
            // keys only
            Modal::Chrome(_) => ModalOut::Nothing,
            // the Resume button
            Modal::Goal(g) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some(_) if g.can_resume() => g.resume(),
                _ => ModalOut::Nothing,
            },
            // a read-only window: the wheel and the keys move it
            Modal::Sent(_) => ModalOut::Nothing,
            Modal::Work(v) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => v.click_row(*i),
                None => ModalOut::Nothing,
            },
            // keys only
            Modal::Worktree(_) => ModalOut::Nothing,
            Modal::Info(i) => {
                if contains(i.close, x, y) || !contains(i.window, x, y) {
                    return ModalOut::Close;
                }
                if let Some(t) = i.tabs.iter().position(|r| contains(*r, x, y)) {
                    i.set_tab(t);
                }
                ModalOut::Nothing
            }
        }
    }

    /// The pointer moved to (x, y): a button under it lights up. True when that changed.
    pub fn hover(&mut self, x: u16, y: u16) -> bool {
        match self {
            Modal::Agents(a) => a.on_hover(x, y),
            Modal::Info(i) => {
                let on = contains(i.close, x, y);
                std::mem::replace(&mut i.hover, on) != on
            }
            _ => false,
        }
    }

    pub fn scroll_by(&mut self, delta: i32) {
        match self {
            Modal::Permission(p) => p.scroll = (p.scroll as i32 + delta).max(0) as usize,
            Modal::Question(a) => a.scroll = (a.scroll as i32 + delta).max(0) as usize,
            Modal::Help { scroll, .. } => *scroll = (*scroll as i32 + delta).max(0) as usize,
            Modal::Picker(p) => {
                if !p.ranked.is_empty() {
                    p.selected = ((p.selected as i32 + delta).rem_euclid(p.ranked.len() as i32)) as usize;
                }
            }
            Modal::Setup(s) => s.scroll_by(delta),
            Modal::Info(i) => i.scroll = (i.scroll as i32 + delta).max(0) as usize,
            Modal::Agents(a) => a.scroll_by(delta),
            Modal::Jobs(j) => j.scroll_by(delta),
            Modal::Todo(t) => t.scroll_by(delta),
            Modal::Mcp(m) => m.scroll_by(delta),
            Modal::Chrome(c) => c.scroll_by(delta),
            Modal::Goal(g) => g.scroll_by(delta),
            Modal::Sent(v) => v.scroll_by(delta),
            Modal::Work(v) => v.scroll_by(delta),
            Modal::Worktree(v) => v.scroll_by(delta),
            Modal::Trust(_) => {}
        }
    }

    /// Scrolls the body so that its line `off` is the first in sight (a dragged scrollbar).
    /// A list scrolls by its selection, so the selection moves to the row that brings the
    /// view there; `viewport` is the body's height, `first` the body line the list starts at.
    pub fn set_scroll(&mut self, off: usize, viewport: usize, first: usize) {
        fn pick(list: &mut Picker, off: usize, viewport: usize, first: usize) {
            if list.ranked.is_empty() {
                return;
            }
            let row = if off == 0 {
                list.selected.min(viewport.saturating_sub(first + 1))
            } else {
                (off + viewport).saturating_sub(first + 1)
            };
            list.selected = row.min(list.ranked.len() - 1);
        }
        match self {
            Modal::Permission(p) => p.scroll = off,
            Modal::Question(a) => a.scroll = off,
            Modal::Help { scroll, .. } => *scroll = off,
            Modal::Info(i) => i.scroll = off,
            Modal::Agents(a) => a.scroll = off,
            Modal::Jobs(j) => j.scroll = off,
            Modal::Todo(t) => t.scroll_to_line(off),
            Modal::Mcp(m) => m.scroll = off,
            Modal::Chrome(c) => c.scroll = off,
            Modal::Goal(g) => g.scroll = off,
            Modal::Sent(v) => v.scroll = off,
            Modal::Work(v) => v.scroll = off,
            Modal::Worktree(v) => v.scroll = off,
            Modal::Picker(p) => pick(p, off, viewport, first),
            Modal::Setup(s) => pick(&mut s.list, off, viewport, first),
            Modal::Trust(_) => {}
        }
    }
}

use super::*;

/// The glyph of an event kind: the Unicode form, or the ASCII one when `ascii`.
pub fn glyph(kind: EvKind, ascii: bool) -> &'static str {
    use EvKind::*;
    let (u, a) = match kind {
        SessionStart => ("▸", ">"),
        SessionEnd => ("■", "#"),
        TurnStart => ("›", ">"),
        TurnEnd => ("▪", "."),
        Thinking => ("∴", ":"),
        Read => ("◦", "r"),
        Search => ("◎", "s"),
        Edit => ("✎", "e"),
        FileWritten => ("▪", "w"),
        Run => ("❯", "$"),
        Web => ("◍", "w"),
        Tool => ("•", "t"),
        PermissionWait => ("⚿", "!"),
        PermissionDone => ("✓", "+"),
        Question => ("◆", "?"),
        Answer => ("◇", "."),
        SubSpawn => ("●", "o"),
        SubDone => ("✓", "+"),
        MsgOut => ("✉", "M"),
        MsgIn => ("✉", "M"),
        MsgRead => ("✓", "+"),
        Compact => ("▤", "="),
        Error => ("✗", "x"),
        Retry => ("⟳", "~"),
        RateLimit => ("⧖", "z"),
        TestsPass => ("✔", "+"),
        TestsFail => ("✘", "x"),
        GitCommit => ("◉", "c"),
        GitPush => ("⇡", "^"),
        Todo => ("≡", "="),
        JobStart => ("⠋", "*"),
        JobDone => ("✓", "+"),
        Idle => ("○", "o"),
        Stall => ("◐", "!"),
        Loop => ("↻", "@"),
        ModelSwitch => ("⇄", "%"),
        Cost => ("$", "$"),
    };
    if ascii {
        a
    } else {
        u
    }
}

/// The colour of an event kind (a `Theme` field).
pub fn color(kind: EvKind, theme: &Theme) -> Color {
    use EvKind::*;
    match kind {
        SessionStart | PermissionDone | SubSpawn | SubDone | MsgRead | TestsPass => theme.success,
        SessionEnd | Read | Tool | JobDone | Idle | Cost => theme.dim,
        TurnStart | Edit | FileWritten | MsgIn | GitCommit | GitPush | Todo => theme.accent,
        TurnEnd | Run => theme.fg,
        Thinking => theme.dim2,
        Search | Web | Question | Answer | MsgOut | Compact | JobStart | ModelSwitch => theme.accent2,
        PermissionWait => theme.warn2,
        Error | TestsFail | Loop => theme.error,
        Retry | RateLimit | Stall => theme.warn,
    }
}

/// Kinds that must read in a mono theme without colour: bold carries them.
pub fn loud(kind: EvKind) -> bool {
    matches!(
        kind,
        EvKind::Error
            | EvKind::PermissionWait
            | EvKind::Question
            | EvKind::Stall
            | EvKind::Loop
            | EvKind::TestsFail
            | EvKind::RateLimit
            | EvKind::Run
    )
}

/// The frames of a live slot, per kind, and how long each lasts.
fn live_frames(kind: EvKind, ascii: bool) -> Option<(&'static [&'static str], u64)> {
    const SPIN: [&str; 4] = ["◜", "◝", "◞", "◟"];
    const WAVE: [&str; 4] = ["⠁", "⠂", "⠄", "⠂"];
    const BAR: [&str; 4] = ["|", "/", "-", "\\"];
    match kind {
        EvKind::Thinking if ascii => Some((&BAR, 120)),
        EvKind::Thinking => Some((&WAVE, 120)),
        EvKind::Run | EvKind::Web | EvKind::Tool if ascii => Some((&BAR, 100)),
        EvKind::Run | EvKind::Web | EvKind::Tool => Some((&SPIN, 100)),
        _ => None,
    }
}

/// The frame of a live slot `phase_ms` into the animation; None for a kind that has none.
pub fn live_frame(kind: EvKind, phase_ms: u64, ascii: bool) -> Option<&'static str> {
    let (frames, each) = live_frames(kind, ascii)?;
    Some(frames[(phase_ms / each) as usize % frames.len()])
}

/// The four-phase spinner of a retry (and a job), `phase_ms` into the animation.
pub fn retry_frame(phase_ms: u64, ascii: bool) -> &'static str {
    const RING: [&str; 4] = ["◐", "◓", "◑", "◒"];
    const BAR: [&str; 4] = ["|", "/", "-", "\\"];
    let i = (phase_ms / 125) as usize % 4;
    if ascii {
        BAR[i]
    } else {
        RING[i]
    }
}

/// The braille spinner of a running job.
pub fn job_frame(phase_ms: u64, ascii: bool) -> &'static str {
    const DOTS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    const BAR: [&str; 4] = ["|", "/", "-", "\\"];
    if ascii {
        BAR[(phase_ms / 100) as usize % 4]
    } else {
        DOTS[(phase_ms / 80) as usize % 10]
    }
}

// ------------------------------------------------------------------------------------------ the ribbon

/// One cell group of the ribbon: a glyph (and a repeat count) with its look.
#[derive(Debug, Clone, PartialEq)]
pub struct RibbonCell {
    pub text: String,
    pub style: Style,
    pub kind: Option<EvKind>,
}

impl RibbonCell {
    pub fn width(&self) -> usize {
        width(&self.text)
    }
}

/// Where the live slot's animation is: `Some(ms)` since the view opened, for a session that works now.
pub type LivePhase = Option<u64>;

/// The last events as `cells` columns, newest at the right, no gaps; the left is blank when there are fewer
/// events. A run of the same kind folded by the supervisor (`n`) takes two columns (`✎3`). Older cells fade
/// towards the dim ground by position (the oldest 40%); an error keeps its red for 30 s. Returns the cells and,
/// for each event drawn, the column it starts at (for the effects that act on one glyph).
pub fn ribbon(
    events: &[Ev],
    cells: usize,
    theme: &Theme,
    ascii: bool,
    clock: Secs,
    live: LivePhase,
) -> (Vec<RibbonCell>, Vec<(usize, EvKind, Secs)>) {
    // from the newest back, while it fits
    let mut items: Vec<(&Ev, usize)> = Vec::new();
    let mut used = 0;
    for e in events.iter().rev() {
        let w = if e.n > 1 { 2 } else { 1 };
        if used + w > cells {
            break;
        }
        items.push((e, w));
        used += w;
    }
    items.reverse();
    let count = items.len().max(1);
    let mut out: Vec<RibbonCell> = Vec::new();
    let mut marks: Vec<(usize, EvKind, Secs)> = Vec::new();
    let mut col = cells - used;
    if col > 0 {
        out.push(RibbonCell { text: " ".repeat(col), style: Style::default(), kind: None });
    }
    for (i, (e, w)) in items.iter().enumerate() {
        let last = i + 1 == items.len();
        let mut g = glyph(e.kind, ascii).to_string();
        if last {
            if let Some(f) = live.and_then(|ms| live_frame(e.kind, ms, ascii)) {
                g = f.to_string();
            }
        }
        if *w == 2 {
            g.push(char::from_digit(e.n.min(9), 10).unwrap_or('+'));
        }
        // the oldest 40% fade towards the dim ground
        let pos = i as f32 / count as f32;
        let age = if pos < 0.4 { (0.4 - pos) / 0.4 * 0.6 } else { 0.0 };
        let keep_red = e.kind == EvKind::Error && clock - e.at <= ERROR_RED_SECS;
        let base = color(e.kind, theme);
        let c = if keep_red { base } else { fade(theme, base, theme.dim2, age) };
        let mut style = theme.style(c);
        if theme.mono {
            style = Style::default();
            if loud(e.kind) {
                style = style.add_modifier(Modifier::BOLD);
            }
            if age > 0.3 {
                style = style.add_modifier(Modifier::DIM);
            }
        } else if loud(e.kind) && e.kind == EvKind::Run {
            style = style.add_modifier(Modifier::BOLD);
        }
        marks.push((col, e.kind, e.at));
        col += w;
        out.push(RibbonCell { text: g, style, kind: Some(e.kind) });
    }
    (out, marks)
}

/// The ribbon as spans.
pub fn ribbon_spans(cells: &[RibbonCell]) -> Vec<Span<'static>> {
    cells.iter().map(|c| Span::styled(c.text.clone(), c.style)).collect()
}

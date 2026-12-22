/// The keys, in groups, each line verb first (docs/READABLE-TEXT.md).
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Stop",
        &[
            ("Esc", "stop the turn · again: clear the draft or close"),
            ("Ctrl+C", "stop · twice in 2 s: quit"),
            ("Esc Esc", "rewind to an earlier message (files too; empty draft, idle)"),
        ],
    ),
    (
        "Write",
        &[
            ("Enter", "send"),
            ("Ctrl+J / Alt+Enter", "new line"),
            ("→", "complete the word shown in grey"),
            ("↑ / ↓", "go through past requests (kept between runs)"),
            ("Ctrl+R", "search past requests"),
            ("Ctrl+Z / Alt+Z", "undo / redo"),
            ("Ctrl+A / E", "go to line start / end"),
            ("Ctrl+K / W", "delete to the end / the word before"),
            ("Ctrl+U", "cut to the start of the line"),
            ("Alt+B / F", "move one word back / forward"),
            ("Ctrl+V", "paste text, or attach a copied image"),
            ("Ctrl+G", "write in $VISUAL or $EDITOR"),
            ("F5", "dictate; Enter stops, Esc discards"),
            ("Click / drag", "place the cursor / select text (copied on release)"),
        ],
    ),
    (
        "Open",
        &[
            ("/", "open commands"),
            ("@", "pick a file"),
            ("!", "run a shell command"),
            ("Ctrl+Space / Alt+P", "open commands over a draft (the draft comes back)"),
            ("Ctrl+B", "show the side panel: goal, todo, changed files"),
            ("F3", "list what the curator added to a model call (again: the call before)"),
            ("F4", "open or close the side diff panel (selected edit, else the latest)"),
            ("?  / F1", "show this help (empty draft)"),
        ],
    ),
    (
        "Read",
        &[
            ("PgUp / PgDn", "scroll"),
            ("Home / End", "go to top / bottom (empty draft)"),
            ("Ctrl+F", "search · Enter: next · Shift+Enter: previous"),
            ("Ctrl+O", "fold or open every tool group, tool card and thinking block"),
            ("Ctrl+T", "show or hide thinking"),
            ("Ctrl+P", "show code as source or as rendered"),
            ("Ctrl+Y", "copy the last reply"),
            ("Drag", "select a code block, output or diff alone; start in prose to cross blocks (copied on release)"),
            ("Double / triple click", "word / whole block or line"),
            ("Alt+Drag / Ctrl+Drag", "select freely, with no box limits"),
            ("Ctrl+Click", "open the link under the pointer in the browser"),
            ("Shift+Drag", "select with the terminal · /settings mouse turns the mouse on or off"),
            ("Scrollbar", "drag it, or click to jump"),
            ("Ctrl+L", "redraw the screen"),
        ],
    ),
    (
        "Blocks",
        &[
            ("Shift+↑ / Tab", "select the last block (empty draft)"),
            ("↑ / ↓", "select the previous / next block"),
            ("→ / ←", "open / fold the block · Enter: toggle"),
            ("Click", "select a block · on its first line: fold or open"),
            ("Esc", "leave the blocks"),
        ],
    ),
    (
        "Diff viewer (/diff)",
        &[
            ("↑ ↓ / j k", "file in the list · scroll when the diff has focus"),
            ("Enter / Tab", "move focus between the list and the diff"),
            ("n / p", "next / previous hunk"),
            ("z or Space / f", "fold a hunk / fold all"),
            ("s", "side by side (160 columns or more)"),
            ("PgUp PgDn Home End", "scroll the diff · ← → move sideways"),
            ("y", "copy the file's diff"),
            ("q / Esc", "close"),
        ],
    ),
    (
        "Mode",
        &[
            ("Shift+Tab", "switch mode: ask → accept-edits → plan"),
            ("/plan [text]", "plan first: the model reads, you approve, then it writes"),
            ("Status bar", "click the model: switch · the gauge: /context · the cost: /usage · the goal: its window"),
        ],
    ),
];

/// The help rows for this system: the same table, with the macOS terminals' own gestures in place of the ones that
/// do not reach the app there (Ctrl+click is a right click, Shift+drag is not the bypass key of Terminal.app), and
/// a group of notes only a Mac needs.
pub fn help_rows(macos: bool) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let mut rows: Vec<(&'static str, Vec<(&'static str, &'static str)>)> =
        HELP.iter().map(|(g, keys)| (*g, keys.to_vec())).collect();
    if !macos {
        return rows;
    }
    for (_, keys) in rows.iter_mut() {
        for row in keys.iter_mut() {
            match row.0 {
                "Ctrl+Click" => *row = ("Option+Click", "open the link under the pointer in the browser"),
                "Shift+Drag" => *row = (
                    "Option+Drag / Fn+Drag",
                    "Option+Drag (iTerm2, VS Code) · Fn+Drag (Terminal.app) · Shift+Drag (kitty, Ghostty, WezTerm): \
                         select with the terminal · /settings mouse turns the mouse on or off",
                ),
                _ => {}
            }
        }
    }
    rows.push((
        "On a Mac",
        vec![
            ("Cmd+V / Ctrl+V", "Cmd+V pastes text; Ctrl+V attaches an image from the clipboard"),
            (
                "Option+Enter",
                "needs Option as Meta (Terminal.app: Settings > Profiles > Keyboard; iTerm2: Profiles > Keys > Left \
                 Option = Esc+) · Ctrl+J always works",
            ),
            ("F1 F3 F4 F5", "hold Fn for the function keys, or turn on standard function keys in System Settings"),
        ],
    ));
    rows
}

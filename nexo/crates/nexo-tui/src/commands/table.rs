//! The command table: names, aliases, hints, the palette's groups and the hidden old names.

/// One command: its primary name, the other names it answers to, the
/// argument hint and what it does. The order is the order of the palette
/// and decides ties.
#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub name: &'static str,
    /// The palette section it sits under when nothing is typed.
    pub group: &'static str,
    pub aliases: &'static [&'static str],
    pub hint: &'static str,
    pub description: &'static str,
}

const fn spec(
    name: &'static str,
    group: &'static str,
    aliases: &'static [&'static str],
    hint: &'static str,
    description: &'static str,
) -> Spec {
    Spec { name, group, aliases, hint, description }
}

pub const COMMANDS: &[Spec] = &[
    spec("help", "common", &["h", "?"], "", "keys and every command"),
    spec(
        "model",
        "common",
        &["m", "models"],
        "[name|effort|fast|pricing|logout]",
        "model, effort, fast mode, prices, sign-out",
    ),
    spec(
        "permissions",
        "common",
        &["permission", "mode"],
        "[ask|accept-edits|plan|yolo|read-only]",
        "set the permission mode",
    ),
    spec("resume", "common", &["sessions"], "[session|tree|undelete]", "pick a session, or `tree` for its forks"),
    spec(
        "session",
        "common",
        &[],
        "[new|fork|rewind|undo|rename|export|msg|queue]",
        "sessions: new, fork, undo, rename, export",
    ),
    spec("plan", "common", &["planning"], "[text|off]", "plan mode: reads only, plan to approve"),
    spec("ultracode", "common", &[], "<task>", "plan a multi-agent task for approval"),
    spec("compact", "common", &[], "[50k|-50k|summary]", "RACE keeps topic · /cut for a new one"),
    spec("cut", "common", &[], "[50k|-80k]", "free context for a new topic with RACE"),
    spec("clear", "common", &["new"], "", "start a new session here"),
    spec("goal", "common", &["g"], "[text|pause|resume|off]", "keep working towards a goal across turns"),
    spec("loop", "common", &[], "<interval> <prompt>|list|cancel <id>", "repeat a prompt in this session (min 60s)"),
    spec("explore", "common", &[], "<phrase>", "search this session with RACE (preview)"),
    spec("work", "common", &[], "[objective|resume|pause|stop [slug]]", "plan and run a big job, or see its runs"),
    spec("worktree", "common", &["wt"], "", "worktrees: changes, merge, remove, prune"),
    spec("context", "context and tools", &["ctx"], "[live]", "window: context estimates"),
    spec("cost", "context and tools", &["usage"], "[budget|sent]", "window: tokens, cost; budget, last request"),
    spec("status", "context and tools", &["info"], "[doctor]", "version, model, key; doctor checks setup"),
    spec(
        "tools",
        "context and tools",
        &[],
        "[hooks|mcp|skills|plugins|chrome]",
        "tools, hooks, MCP, skills, plugins, Chrome",
    ),
    spec("panel", "context and tools", &[], "[team|jobs|todo]", "projects, team lanes, jobs, to-do"),
    spec("git", "context and tools", &[], "[diff|review|commit|pr]", "diff, review, commit, pull request"),
    spec(
        "memory",
        "context and tools",
        &["instructions"],
        "[user|add <text>|share|init|prompt]",
        "instructions, notes, system prompt",
    ),
    spec(
        "project",
        "context and tools",
        &["projects", "proj"],
        "[new|list|off|archive|delete]",
        "mount projects: task board and notes",
    ),
    spec("settings", "nexo", &[], "[mouse|timestamps|vim|add-dir|theme]", "switches, folders, colours"),
    spec("copy", "nexo", &[], "[code]", "copy the last reply, or its code block"),
    spec("quit", "nexo", &["exit", "q"], "", "leave nexo"),
    spec("logout", "old", &["signout"], "[provider]", "forget a provider's stored key or sign-in"),
    spec("effort", "old", &["reasoning", "think"], "[level|default]", "how much the model reasons"),
    spec("fast", "old", &[], "[on|off]", "use the model's fast version, and back"),
    spec("add-dir", "old", &["adddir"], "<folder>", "let the file tools use one more folder"),
    spec("prompt", "old", &["system"], "[edit]", "show the system prompt; `edit` opens it"),
    spec(
        "pricing",
        "old",
        &["price", "prices"],
        "[in=… out=… cache=… write=…]",
        "the model's prices per million tokens",
    ),
    spec("fork", "old", &[], "", "new session copied from an earlier point"),
    spec("rewind", "old", &["back"], "", "go back to before a message (also Esc Esc)"),
    spec("undo", "old", &["u"], "", "undo the last request and its file edits"),
    spec("init", "old", &[], "", "have the agent write AGENTS.md"),
    spec("review", "old", &[], "[base|commit|--staged]", "review the diff for bugs (no edits)"),
    spec("commit", "old", &[], "[hint]", "commit the staged changes with a message"),
    spec("pr", "old", &["pull-request"], "[base]", "push the branch and open a pull request"),
    spec("doctor", "old", &[], "", "check the setup: files, provider, key"),
    spec("hooks", "old", &[], "", "the hooks loaded, and where from"),
    spec("mcp", "old", &[], "", "the MCP servers: state, tools, log in"),
    spec("chrome", "old", &["browser"], "", "connect your own Chrome, Edge or Brave"),
    spec("skills", "old", &[], "", "skills found; /skill-name runs one"),
    spec("plugins", "old", &[], "", "the installed plugins and what each adds"),
    spec("budget", "old", &["limit", "spend"], "[dollars|off]", "what this session and today cost"),
    spec("jobs", "old", &["bg"], "[kill [id]]", "the background jobs and their output"),
    spec("export", "old", &["save"], "[html|json] [path]", "save the chat as markdown, HTML or JSON"),
    spec("rename", "old", &["title", "name"], "<name>", "give this session a name"),
    spec("msg", "old", &["mail", "tell"], "<session> <text>", "write to another running session"),
    spec("diff", "old", &[], "", "browse staged, unstaged and new files"),
    spec("sent", "old", &["request"], "", "window: last prepared request summary"),
    spec("theme", "old", &[], "[name]", "change the colours"),
    spec("shared-memory", "old", &[], "[<id>|list|off|read|write]", "other sessions' memory, shared notes"),
    spec("todo", "old", &["tasks"], "", "the todo list, every item with its state"),
    spec("team", "old", &["lanes"], "", "the panel on its team lanes"),
    spec("queue", "old", &["queued"], "", "requests waiting for the turn to end"),
];

/// Compatibility rewrites: `(old name, command, arguments put before the ones typed)`.
/// These normally have no menu line; `context-live` is also listed so the map is
/// discoverable, but keeps its original argument-ignoring behaviour here.
/// Typing an old name is the same as typing the command with those arguments.
pub(super) const HIDDEN: &[(&str, &str, &str)] = &[
    ("agents", "panel", ""),
    ("approvals", "permissions", ""),
    ("provider", "model", ""),
    ("providers", "model", ""),
    ("login", "model", ""),
    ("signin", "model", ""),
    ("keys", "help", ""),
    ("keybindings", "help", ""),
    ("config", "status", ""),
    ("yolo", "permissions", "yolo"),
    ("mouse", "settings", "mouse"),
    ("timestamps", "settings", "timestamps"),
    ("vim", "settings", "vim"),
    ("context-live", "context", "live"),
    ("live", "context", "live"),
    ("map", "context", "live"),
    ("tree", "resume", "tree"),
    ("undelete", "resume", "undelete"),
    ("restore", "resume", "undelete"),
    ("mem", "memory", "share"),
    ("memory-shared", "memory", "share"),
    ("share", "memory", "share"),
    ("note", "memory", "add"),
    ("remember", "memory", "add"),
];

pub(super) fn hidden(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    HIDDEN.iter().find(|(a, _, _)| *a == name)
}

/// Whether `name` is an old name with no line of its own.
pub fn is_hidden(name: &str) -> bool {
    hidden(name).is_some()
}

/// The spec a name or alias stands for.
pub fn lookup(name: &str) -> Option<&'static Spec> {
    let name = hidden(name).map_or(name, |(_, n, _)| n);
    COMMANDS.iter().find(|s| s.name == name || s.aliases.contains(&name))
}

/// Every command name (without the slash), in the table's order: the palette's rows are these, so the index of a
/// name here is its index in `COMMANDS`. Only `is_listed` ones are shown.
pub fn names() -> Vec<String> {
    COMMANDS.iter().map(|s| s.name.to_string()).collect()
}

/// The group of the commands that have no line of their own: they are a word of a listed command.
pub const OLD: &str = "old";

/// Subcommands: `(listed command, word after it, the command it stands for)`. `/git review` is `/review`;
/// the old names keep their own table line, so both ways run the same action.
pub const SUBS: &[(&str, &str, &str)] = &[
    ("model", "effort", "effort"),
    ("model", "fast", "fast"),
    ("model", "pricing", "pricing"),
    ("model", "logout", "logout"),
    ("session", "new", "clear"),
    ("session", "resume", "resume"),
    ("session", "fork", "fork"),
    ("session", "rewind", "rewind"),
    ("session", "undo", "undo"),
    ("session", "rename", "rename"),
    ("session", "export", "export"),
    ("session", "msg", "msg"),
    ("session", "queue", "queue"),
    ("cost", "budget", "budget"),
    ("cost", "sent", "sent"),
    ("status", "doctor", "doctor"),
    ("tools", "hooks", "hooks"),
    ("tools", "mcp", "mcp"),
    ("tools", "skills", "skills"),
    ("tools", "plugins", "plugins"),
    ("tools", "chrome", "chrome"),
    ("panel", "team", "team"),
    ("panel", "jobs", "jobs"),
    ("panel", "todo", "todo"),
    ("git", "diff", "diff"),
    ("git", "review", "review"),
    ("git", "commit", "commit"),
    ("git", "pr", "pr"),
    ("memory", "init", "init"),
    ("memory", "prompt", "prompt"),
    ("memory", "shared", "shared-memory"),
    ("settings", "add-dir", "add-dir"),
    ("settings", "theme", "theme"),
];

/// The command `word` stands for after the listed command `parent`.
pub fn sub(parent: &str, word: &str) -> Option<&'static str> {
    SUBS.iter().find(|(p, w, _)| *p == parent && w.eq_ignore_ascii_case(word)).map(|(_, _, c)| *c)
}

/// The listed command an old command is a word of (`effort` → `model`).
pub fn parent_of(name: &str) -> Option<&'static str> {
    SUBS.iter().find(|(_, _, c)| *c == name).map(|(p, _, _)| *p)
}

/// What the palette shows with nothing typed. The other commands are found by typing, and `/help` lists them all.
const MENU: [&str; 12] = [
    "help",
    "model",
    "permissions",
    "resume",
    "session",
    "plan",
    "cut",
    "clear",
    "context",
    "cost",
    "settings",
    "quit",
];

/// Whether the command is in the short menu.
pub(super) fn in_menu(s: &Spec) -> bool {
    MENU.contains(&s.name)
}

/// Whether typing finds the command under its own name, and the help has a line for it.
pub fn is_listed(s: &Spec) -> bool {
    s.group != OLD
}

/// The words after a listed command, so a search for `review` finds `/git`.
pub fn sub_words(parent: &str) -> impl Iterator<Item = &'static str> + '_ {
    SUBS.iter().filter(move |(p, _, _)| *p == parent).map(|(_, w, _)| *w)
}

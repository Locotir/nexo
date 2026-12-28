use super::rank::distance;
use super::table::HIDDEN;
use super::table::{is_listed, parent_of, SUBS};
use super::{
    closed_args, closest, fixed_args, grouped, lookup, names, parse, rank, takes_listed_args, Command, GoalArg,
    COMMANDS,
};
use nexo_core::permission::PermissionMode;

#[test]
fn every_hidden_alias_still_takes_the_arguments_it_took_before_the_fold() {
    // before the fold these ignored whatever followed them
    let ignoring = ["yolo", "mouse", "timestamps", "vim", "context-live", "live", "map", "tree", "login", "signin"];
    for (old, parent, _) in HIDDEN {
        let bare = parse(&format!("/{old}")).unwrap();
        assert!(!matches!(bare, Command::BadArgument(..) | Command::Unknown(_)), "/{old}: {bare:?}");
        assert!(lookup(old).is_some_and(|s| s.name == *parent), "/{old} does not resolve to /{parent}");
        let args: &[&str] = match (ignoring.contains(old), *parent) {
            (true, _) => &["on", "off", "toggle", "whatever x"],
            (_, "permissions") => &["auto", "read-only"],
            _ => &["s1", "x y"],
        };
        for a in args {
            let got = parse(&format!("/{old} {a}")).unwrap();
            assert!(!matches!(got, Command::BadArgument(..) | Command::Unknown(_)), "/{old} {a}: {got:?}");
            if ignoring.contains(old) {
                assert_eq!(got, bare, "/{old} {a}");
            }
        }
    }
    for key in ["mouse", "timestamps", "vim"] {
        let bare = parse(&format!("/settings {key}")).unwrap();
        for v in ["on", "off"] {
            assert_eq!(parse(&format!("/settings {key} {v}")), Some(bare.clone()), "/settings {key} {v}");
        }
    }
    assert_eq!(parse("/settings mouse off"), Some(Command::Mouse));
    assert_eq!(parse("/yolo off"), Some(Command::Permissions(Some(PermissionMode::Auto))));
    assert_eq!(parse("/settings nonsense on"), Some(Command::BadArgument("settings".into(), "nonsense on".into())));
}

#[test]
fn a_goal_word_of_three_letters_is_the_subcommand_it_starts() {
    let goal = |t: &str| parse(&format!("/goal {t}"));
    assert_eq!(goal("res"), Some(Command::Goal(GoalArg::Resume)));
    assert_eq!(goal("resum"), Some(Command::Goal(GoalArg::Resume)));
    assert_eq!(goal("pau"), Some(Command::Goal(GoalArg::Pause)));
    assert_eq!(goal("cle"), Some(Command::Goal(GoalArg::Clear)));
    assert_eq!(goal("don"), Some(Command::Goal(GoalArg::Clear)));
    assert_eq!(goal("non"), Some(Command::Goal(GoalArg::Clear)));
    // too short, not a prefix, or more than one word: a goal
    assert_eq!(goal("re"), Some(Command::Goal(GoalArg::Set("re".into()))));
    assert_eq!(goal("fix"), Some(Command::Goal(GoalArg::Set("fix".into()))));
    assert_eq!(goal("resumes"), Some(Command::Goal(GoalArg::Set("resumes".into()))));
    assert_eq!(goal("res the parser"), Some(Command::Goal(GoalArg::Set("res the parser".into()))));
    assert_eq!(goal("pau now"), Some(Command::Goal(GoalArg::Set("pau now".into()))));
}

#[test]
fn goal_words_in_spanish_and_english_pause_resume_or_clear() {
    let goal = |t: &str| parse(&format!("/goal {t}"));
    for w in ["stop", "Stop", "PAUSA", "para", "¡para!", "parar", "cancel", "cancelar", "detener", "fin"] {
        assert_eq!(goal(w), Some(Command::Goal(GoalArg::Pause)), "{w}");
    }
    for w in ["¿continuar?", "continuar", "sigue", "reanudar", "Resume"] {
        assert_eq!(goal(w), Some(Command::Goal(GoalArg::Resume)), "{w}");
    }
    for w in ["borrar", "quitar"] {
        assert_eq!(goal(w), Some(Command::Goal(GoalArg::Clear)), "{w}");
    }
}

#[test]
fn a_short_goal_word_that_names_one_action_is_that_action() {
    let goal = |t: &str| parse(&format!("/goal {t}"));
    assert_eq!(goal("con"), Some(Command::Goal(GoalArg::Resume)));
    assert_eq!(goal("par"), Some(Command::Goal(GoalArg::Pause)));
    assert_eq!(goal("can"), Some(Command::Goal(GoalArg::Pause)));
}

#[test]
fn a_sentence_starting_with_a_goal_word_is_a_goal() {
    let goal = |t: &str| parse(&format!("/goal {t}"));
    for t in ["para el servidor y escribe el informe", "stop the cron jobs"] {
        assert_eq!(goal(t), Some(Command::Goal(GoalArg::Set(t.into()))), "{t}");
    }
}

#[test]
fn parses_names_aliases_and_arguments() {
    assert_eq!(parse("/model"), Some(Command::Model(None)));
    assert_eq!(parse("/model deepseek/deepseek-chat "), Some(Command::Model(Some("deepseek/deepseek-chat".into()))));
    assert_eq!(parse("/m x"), Some(Command::Model(Some("x".into()))));
    assert_eq!(parse("/fast"), Some(Command::Fast(None)));
    assert_eq!(parse("/fast on"), Some(Command::Fast(Some("on".into()))));
    assert_eq!(parse("/fast"), Some(Command::Fast(None)));
    assert_eq!(parse("/fast on"), Some(Command::Fast(Some("on".into()))));
    assert_eq!(parse("/permissions auto"), Some(Command::Permissions(Some(PermissionMode::Auto))));
    assert_eq!(parse("/mode auto"), Some(Command::Permissions(Some(PermissionMode::Auto))));
    assert_eq!(parse("/permissions sideways"), Some(Command::BadArgument("permissions".into(), "sideways".into())));
    assert_eq!(parse("/yolo"), Some(Command::Permissions(Some(PermissionMode::Auto))));
    assert_eq!(parse("/system"), Some(Command::Prompt));
    assert_eq!(parse("/explore status 4872"), Some(Command::Explore(Some("status 4872".into()))));
    assert_eq!(parse("/work"), Some(Command::Work(None)));
    assert_eq!(parse("/work ship the parser"), Some(Command::Work(Some("ship the parser".into()))));
    assert_eq!(parse("/work resume"), Some(Command::Work(Some("resume".into()))));
    assert_eq!(parse("/work pause my-run"), Some(Command::Work(Some("pause my-run".into()))));
    assert_eq!(parse("/work stop my-run"), Some(Command::Work(Some("stop my-run".into()))));
    assert_eq!(parse("/worktree"), Some(Command::Worktree));
    assert_eq!(parse("/wt"), Some(Command::Worktree));
    assert_eq!(parse("/sent"), Some(Command::Sent));
    assert_eq!(parse("/request"), Some(Command::Sent));
    assert_eq!(parse("/prompt edit"), Some(Command::PromptEdit));
    assert_eq!(parse("/pricing in=1 out=2"), Some(Command::Pricing(Some("in=1 out=2".into()))));
    assert_eq!(parse("/prices"), Some(Command::Pricing(None)));
    assert_eq!(parse("/mouse"), Some(Command::Mouse));
    assert_eq!(parse("/timestamps"), Some(Command::Timestamps));
    assert_eq!(parse("/goal"), Some(Command::Goal(GoalArg::Show)));
    assert_eq!(parse("/goal make the tests pass"), Some(Command::Goal(GoalArg::Set("make the tests pass".into()))));
    assert_eq!(parse("/goal off"), Some(Command::Goal(GoalArg::Clear)));
    assert_eq!(parse("/goal pause"), Some(Command::Goal(GoalArg::Pause)));
    assert_eq!(parse("/goal resume"), Some(Command::Goal(GoalArg::Resume)));
    assert_eq!(parse("/goal pause the cron jobs"), Some(Command::Goal(GoalArg::Set("pause the cron jobs".into()))));
    assert_eq!(parse("/plan"), Some(Command::Plan(None)));
    assert_eq!(parse("/planning add a cache"), Some(Command::Plan(Some("add a cache".into()))));
    assert_eq!(parse("/g x"), Some(Command::Goal(GoalArg::Set("x".into()))));
    assert_eq!(parse("/q"), Some(Command::Quit));
    assert_eq!(parse("/exit"), Some(Command::Quit));
    assert_eq!(parse("/resume"), Some(Command::Sessions));
    assert_eq!(parse("/sessions"), Some(Command::Sessions));
    assert_eq!(parse("/resume parser fix"), Some(Command::Resume("parser fix".into())));
    assert_eq!(parse("/undelete"), Some(Command::Undelete(None)));
    assert_eq!(parse("/mem s1 the parser"), Some(Command::Mem(Some("s1 the parser".into()))));
    assert_eq!(parse("/restore 2026-1"), Some(Command::Undelete(Some("2026-1".into()))));
    assert_eq!(parse("/export notes.md"), Some(Command::Export(Some("notes.md".into()))));
    assert_eq!(parse("/save"), Some(Command::Export(None)));
    assert_eq!(parse("/rename parser de pesos"), Some(Command::Rename(Some("parser de pesos".into()))));
    assert_eq!(parse("/add-dir ../lib"), Some(Command::AddDir(Some("../lib".into()))));
    assert_eq!(parse("/add-dir"), Some(Command::AddDir(None)));
    assert_eq!(parse("/memory"), Some(Command::Memory { user: false }));
    assert_eq!(parse("/memory user"), Some(Command::Memory { user: true }));
    assert_eq!(parse("/remember use tabs"), Some(Command::Remember(Some("use tabs".into()))));
    assert_eq!(parse("/note run the tests"), Some(Command::Remember(Some("run the tests".into()))));
    assert_eq!(parse("/logout"), Some(Command::Logout(None)));
    assert_eq!(parse("/signout openai"), Some(Command::Logout(Some("openai".into()))));
    assert!(matches!(parse("/approvals auto"), Some(Command::Permissions(_))), "the Codex name");
    assert_eq!(parse("/memory all"), Some(Command::BadArgument("memory".into(), "all".into())));
    assert_eq!(parse("/title"), Some(Command::Rename(None)));
    assert_eq!(parse("/diff"), Some(Command::Diff));
    assert_eq!(parse("/back"), Some(Command::Rewind));
    assert_eq!(parse("/fork"), Some(Command::Fork));
    assert_eq!(parse("/tree"), Some(Command::Tree));
    assert_eq!(parse("/ctx"), Some(Command::Context));
    assert_eq!(parse("/context-live"), Some(Command::ContextLive));
    assert_eq!(parse("/live"), Some(Command::ContextLive));
    assert_eq!(parse("/usage"), Some(Command::Cost));
    assert_eq!(parse("/new"), Some(Command::Clear));
    assert_eq!(parse("/?"), Some(Command::Help));
    assert_eq!(parse("/nope"), Some(Command::Unknown("nope".into())));
    assert_eq!(parse("/login"), Some(Command::Login));
    assert_eq!(parse("/settings"), Some(Command::Settings));
    assert_eq!(parse("/doctor"), Some(Command::Doctor));
    assert_eq!(parse("/models"), Some(Command::Model(None)));
    assert_eq!(parse("hello"), None);
    assert!(names().contains(&"compact".to_string()));
    assert!(names().contains(&"resume".to_string()) && !names().contains(&"sessions".to_string()));
}

#[test]
fn the_old_names_of_repeated_commands_still_work_without_a_line_of_their_own() {
    assert_eq!(parse("/provider"), Some(Command::Model(None)));
    assert_eq!(parse("/providers"), Some(Command::Model(None)));
    assert_eq!(parse("/keys"), Some(Command::Help));
    assert_eq!(parse("/keybindings"), Some(Command::Help));
    assert_eq!(parse("/config"), Some(Command::Status));
    assert_eq!(parse("/yolo"), Some(Command::Permissions(Some(PermissionMode::Auto))));
    for (old, new) in [
        ("/login", Command::Login),
        ("/signin", Command::Login),
        ("/mouse", Command::Mouse),
        ("/timestamps", Command::Timestamps),
        ("/vim", Command::Vim),
        ("/settings", Command::Settings),
        ("/settings mouse", Command::Mouse),
        ("/context live", Command::ContextLive),
        ("/context-live", Command::ContextLive),
        ("/live", Command::ContextLive),
        ("/map", Command::ContextLive),
        ("/context", Command::Context),
        ("/tree", Command::Tree),
        ("/resume tree", Command::Tree),
        ("/undelete", Command::Undelete(None)),
        ("/undelete s1", Command::Undelete(Some("s1".into()))),
        ("/restore s1", Command::Undelete(Some("s1".into()))),
        ("/resume undelete s1", Command::Undelete(Some("s1".into()))),
        ("/shared-memory", Command::SharedMemory(None)),
        ("/shared-memory read 1", Command::SharedMemory(Some("read 1".into()))),
        ("/shared-memory s1 the tabs", Command::SharedMemory(Some("s1 the tabs".into()))),
        ("/shared-memory list", Command::SharedMemory(Some("list".into()))),
        ("/share s1 the tabs", Command::Mem(Some("s1 the tabs".into()))),
        ("/memory-shared off", Command::Mem(Some("off".into()))),
        ("/memory share off", Command::Mem(Some("off".into()))),
        ("/note", Command::Remember(None)),
        ("/note use tabs", Command::Remember(Some("use tabs".into()))),
        ("/remember use tabs", Command::Remember(Some("use tabs".into()))),
        ("/memory add use tabs", Command::Remember(Some("use tabs".into()))),
        ("/resume s1", Command::Resume("s1".into())),
    ] {
        assert_eq!(parse(old), Some(new), "{old}");
    }
    assert_eq!(parse("/settings nonsense"), Some(Command::BadArgument("settings".into(), "nonsense".into())));
    let shown = names();
    for old in [
        "login",
        "signin",
        "mouse",
        "timestamps",
        "vim",
        "live",
        "map",
        "tree",
        "undelete",
        "restore",
        "mem",
        "memory-shared",
        "share",
        "note",
        "remember",
    ] {
        assert!(!shown.contains(&old.to_string()), "/{old} still has its own line");
        assert!(COMMANDS.iter().all(|s| !s.aliases.contains(&old)), "/{old} is still a listed alias");
        assert!(lookup(old).is_some(), "/{old} no longer resolves");
        assert!(COMMANDS.iter().all(|s| s.name != old), "/{old} is a menu command");
    }
    assert_eq!(COMMANDS.len(), 57, "the menu has grown or shrunk: update this on purpose");
    for old in ["provider", "keys", "config", "yolo"] {
        assert!(!shown.contains(&old.to_string()), "/{old} still has its own line");
    }
}

fn first(q: &str) -> (&'static str, Option<&'static str>) {
    let r = rank(q);
    (COMMANDS[r[0].index].name, r[0].via_alias)
}

#[test]
fn ranks_primary_names_before_aliases_before_fuzzy_matches() {
    assert_eq!(first("ses"), ("session", None), "a name prefix wins over an alias");
    assert_eq!(first("sessions"), ("resume", Some("sessions")), "an alias finds its command");
    assert_eq!(first("re"), ("resume", None), "resume before rewind, by table order");
    assert_eq!(rank("re")[0].index, rank("resume")[0].index);
    assert!(rank("rew").iter().any(|r| COMMANDS[r.index].name == "session"), "rewind lives under /session");
    assert_eq!(first("mo"), ("model", None));
    assert_eq!(first("mode"), ("model", None), "a primary-name prefix wins even over an exact alias");
    assert_eq!(first("sys"), ("memory", Some("system")), "an old alias finds the folder it moved into");
    assert_eq!(first("exi"), ("quit", Some("exit")));
    assert_eq!(first("q"), ("quit", None), "the name's own prefix, not the alias");
    assert_eq!(first("cmpct"), ("compact", None), "a fuzzy name still matches");
    assert!(rank("zzz").is_empty());
    let by_desc: Vec<_> = rank("search session").iter().map(|r| COMMANDS[r.index].name).collect();
    assert!(by_desc.contains(&"explore"), "every word found in the description: {by_desc:?}");
    let tail = rank("race");
    assert!(
        tail.iter().any(|r| COMMANDS[r.index].name == "explore" && r.hits.is_empty()),
        "a description match lights no letters"
    );
    assert_eq!(rank("").len(), 12);
    assert_eq!(rank("cmpct")[0].hits, vec![0, 2, 3, 5, 6], "the letters it matched");
    assert_eq!(rank("ses")[0].hits, vec![0, 1, 2], "in the alias it matched through");
    let names: Vec<_> = rank("c").iter().map(|r| COMMANDS[r.index].name).collect();
    assert!(
        names.starts_with(&["compact", "cut", "clear"])
            && ["cost", "context", "copy"].iter().all(|n| names.contains(n)),
        "{names:?}"
    );
}

#[test]
fn context_live_is_still_reachable() {
    assert_eq!(parse("/context-live"), Some(Command::ContextLive));
    assert_eq!(parse("/context live"), Some(Command::ContextLive));
    assert_eq!(first("context-l"), ("context", Some("context-live")));
}

#[test]
fn chrome_opens_the_browser_window_and_is_listed() {
    assert_eq!(parse("/chrome"), Some(Command::Chrome));
    assert_eq!(parse("/browser"), Some(Command::Chrome));
    let s = lookup("chrome").expect("a listed command");
    assert!(!s.description.is_empty(), "the menu and /help show its line");
}

#[test]
fn team_opens_the_lanes_window_and_is_listed() {
    assert_eq!(parse("/team"), Some(Command::Team));
    assert_eq!(parse("/lanes"), Some(Command::Team));
    let s = lookup("team").expect("a listed command");
    assert!(!s.description.is_empty(), "the menu and /help show its line");
}

#[test]
fn every_command_sits_in_one_group() {
    let g = grouped();
    assert!(g.iter().all(|(_, i)| is_listed(&COMMANDS[*i])), "the menu shows an old name");
    for s in COMMANDS.iter().filter(|s| is_listed(s)) {
        assert_eq!(first(s.name).0, s.name, "typing finds what the menu leaves out");
    }
    assert!(COMMANDS.iter().all(|s| !s.group.is_empty()), "a command has no group");
    assert!(COMMANDS.iter().all(|s| is_listed(s) || parent_of(s.name).is_some()), "an old line with no folder");
}

#[test]
fn a_typo_finds_the_command_it_meant() {
    assert_eq!(closest("modle"), Some("model"));
    assert_eq!(closest("exti"), Some("quit"));
    assert_eq!(closest("comapct"), Some("compact"));
    assert_eq!(closest("zzzzzzzz"), None);
    assert_eq!(distance("kitten", "sitting"), 3);
    assert_eq!(distance("modle", "model"), 1);
}

#[test]
fn knows_which_arguments_it_can_list() {
    for name in ["permissions", "prompt", "copy", "model", "effort", "theme", "goal"] {
        assert!(takes_listed_args(name), "{name}");
    }
    assert!(takes_listed_args("rename") && takes_listed_args("export") && takes_listed_args("compact"));
    assert!(!closed_args("compact"), "/compact accepts free token counts alongside `summary`");
    for (v, _) in fixed_args("permissions") {
        assert!(PermissionMode::parse(v).is_some(), "{v}");
    }
    assert!(closed_args("permissions") && !closed_args("goal") && !closed_args("model"));
}

#[test]
fn the_palette_lists_only_the_short_set_in_this_order() {
    let rows: Vec<String> = grouped().iter().map(|(g, i)| format!("{g}/{}", COMMANDS[*i].name)).collect();
    let want = "common/help common/model common/permissions common/resume common/session common/plan common/cut \
common/clear context and tools/context context and tools/cost nexo/settings nexo/quit";
    assert_eq!(rows.join(" "), want);
    assert_eq!(rank("").len(), 12);
}

#[test]
fn every_old_name_still_runs_the_same_action_as_its_folder_word() {
    for (parent, word, target) in SUBS {
        assert!(lookup(parent).is_some_and(is_listed), "/{parent} is not listed");
        let old = parse(&format!("/{target}"));
        let new = parse(&format!("/{parent} {word}"));
        assert!(!matches!(old, Some(Command::Unknown(_))), "/{target}");
        // the bare old name and the folder word are the same action (a folder word takes the arguments too)
        assert_eq!(old, new, "/{parent} {word} is not /{target}");
        let old = parse(&format!("/{target} x y"));
        let new = parse(&format!("/{parent} {word} x y"));
        assert_eq!(old, new, "/{parent} {word} x y");
        assert!(
            !is_listed(lookup(target).unwrap()) || *target == "clear" || *target == "resume",
            "/{target} is listed"
        );
        for a in lookup(target).unwrap().aliases {
            assert_eq!(parse(&format!("/{a}")), parse(&format!("/{target}")), "/{a}");
        }
    }
    assert_eq!(parse("/session"), Some(Command::Sessions));
    assert_eq!(parse("/git"), Some(Command::Diff));
    assert_eq!(parse("/model effort high"), Some(Command::Effort(Some("high".into()))));
    assert_eq!(parse("/panel jobs kill 3"), Some(Command::Jobs(Some(Some(3)))));
    assert_eq!(parse("/session new"), Some(Command::Clear));
}

#[test]
fn old_names_are_found_in_the_palette_through_their_folder_but_not_listed() {
    let shown = names_listed();
    for old in
        ["effort", "fast", "budget", "doctor", "hooks", "mcp", "diff", "review", "fork", "export", "jobs", "theme"]
    {
        assert!(!shown.contains(&old.to_string()), "/{old} is listed");
        let r = rank(old);
        assert!(!r.is_empty(), "/{old} finds nothing");
        assert!(is_listed(&COMMANDS[r[0].index]), "/{old} lands on an unlisted line");
    }
    assert_eq!(COMMANDS[rank("effo")[0].index].name, "model");
}

#[test]
fn a_folder_completes_its_words_and_every_listed_command_has_a_help_line() {
    for folder in ["session", "git", "tools", "panel", "model", "settings", "cost", "status", "memory"] {
        assert!(takes_listed_args(folder), "{folder}");
        let words: Vec<_> = fixed_args(folder).iter().map(|(w, _)| *w).collect();
        for (p, w, _) in SUBS.iter().filter(|(p, _, _)| *p == folder) {
            assert!(words.contains(w), "/{p} does not offer {w}");
        }
        assert!(fixed_args(folder).iter().all(|(_, d)| !d.is_empty()), "/{folder} has a word with no help");
    }
    for s in COMMANDS.iter().filter(|s| is_listed(s)) {
        assert!(!s.description.is_empty(), "/{} has no help line", s.name);
    }
}

fn names_listed() -> Vec<String> {
    COMMANDS.iter().filter(|s| is_listed(s)).map(|s| s.name.to_string()).collect()
}

#[test]
fn every_description_fits_a_narrow_palette_row_whole() {
    // at 80 columns a row keeps about 42 cells for what a command does; a longer text is cut mid-word
    let long: Vec<String> = COMMANDS
        .iter()
        .filter(|s| s.description.chars().count() > 42)
        .map(|s| format!("/{}: {}", s.name, s.description))
        .collect();
    assert!(long.is_empty(), "too long for a narrow row:\n{}", long.join("\n"));
}

#[test]
fn loop_commands_are_recognized() {
    assert_eq!(parse("/loop 5m check status"), Some(Command::Loop(Some("5m check status".into()))));
    assert_eq!(parse("/loop list"), Some(Command::Loop(Some("list".into()))));
    assert_eq!(parse("/loop cancel 2"), Some(Command::Loop(Some("cancel 2".into()))));
}

#[test]
fn project_commands_and_aliases_are_recognized() {
    assert_eq!(parse("/project"), Some(Command::Project(None)));
    assert_eq!(parse("/projects"), Some(Command::Project(None)));
    assert_eq!(
        parse("/proj new nexo-race Nexo & RACE"),
        Some(Command::Project(Some("new nexo-race Nexo & RACE".into())))
    );
    assert_eq!(parse("/project off"), Some(Command::Project(Some("off".into()))));
}

#[test]
fn every_name_and_alias_of_the_old_54_command_table_still_parses_and_resolves() {
    // names and aliases of the table before the cleanup (54 commands), plus the hidden old names
    let old: &[(&str, &[&str])] = &[
        ("help", &["h", "?", "keys", "keybindings"]),
        ("model", &["m", "models", "provider", "providers", "login", "signin"]),
        ("logout", &["signout"]),
        ("effort", &["reasoning", "think"]),
        ("fast", &[]),
        ("permissions", &["permission", "mode", "approvals", "yolo"]),
        ("add-dir", &["adddir"]),
        ("plan", &["planning"]),
        ("ultracode", &[]),
        ("prompt", &["system"]),
        ("memory", &["instructions", "mem", "memory-shared", "share", "note", "remember"]),
        ("pricing", &["price", "prices"]),
        ("loop", &[]),
        ("goal", &["g"]),
        ("compact", &[]),
        ("clear", &["new"]),
        ("resume", &["sessions", "tree", "undelete", "restore"]),
        ("fork", &[]),
        ("rewind", &["back"]),
        ("undo", &["u"]),
        ("init", &[]),
        ("review", &[]),
        ("commit", &[]),
        ("pr", &["pull-request"]),
        ("status", &["info", "config"]),
        ("settings", &["mouse", "timestamps", "vim"]),
        ("doctor", &[]),
        ("tools", &[]),
        ("hooks", &[]),
        ("mcp", &[]),
        ("chrome", &["browser"]),
        ("skills", &[]),
        ("plugins", &[]),
        ("budget", &["limit", "spend"]),
        ("jobs", &["bg"]),
        ("export", &["save"]),
        ("rename", &["title", "name"]),
        ("msg", &["mail", "tell"]),
        ("diff", &[]),
        ("panel", &["agents"]),
        ("cost", &["usage"]),
        ("explore", &[]),
        ("sent", &["request"]),
        ("context", &["ctx", "live", "map", "context-live"]),
        ("theme", &[]),
        ("copy", &[]),
        ("quit", &["exit", "q"]),
        ("shared-memory", &[]),
        ("project", &["projects", "proj"]),
        ("todo", &["tasks"]),
        ("team", &["lanes"]),
        ("queue", &["queued"]),
    ];
    assert_eq!(old.len(), 52); // 53 old palette rows without /sandbox: context-live was one, tested with `context`
    for (name, aliases) in old {
        let base = parse(&format!("/{name}"));
        assert!(!matches!(base, None | Some(Command::Unknown(_))), "/{name}: {base:?}");
        assert!(lookup(name).is_some(), "/{name} does not resolve");
        for a in *aliases {
            let got = parse(&format!("/{a}"));
            assert!(!matches!(got, None | Some(Command::Unknown(_))), "/{a}: {got:?}");
            assert!(lookup(a).is_some(), "/{a} does not resolve");
        }
    }
    assert_eq!(parse("/context-live"), parse("/context live"));
}

#[test]
fn compact_parses_topic_trim_targets_drops_and_summary() {
    use nexo_core::agent::CompactMode;
    assert_eq!(parse("/compact"), Some(Command::Compact(CompactMode::Auto)));
    assert_eq!(parse("/compact summary"), Some(Command::Compact(CompactMode::Summary)));
    assert_eq!(parse("/compact summarise"), Some(Command::Compact(CompactMode::Summary)));
    assert_eq!(parse("/compact 50k"), Some(Command::Compact(CompactMode::Target { tokens: 50_000 })));
    assert_eq!(parse("/compact 50_000"), Some(Command::Compact(CompactMode::Target { tokens: 50_000 })));
    assert_eq!(parse("/compact 0.2m"), Some(Command::Compact(CompactMode::Target { tokens: 200_000 })));
    assert_eq!(parse("/compact -80k"), Some(Command::Compact(CompactMode::Drop { tokens: 80_000 })));
    assert_eq!(parse("/compact -12000"), Some(Command::Compact(CompactMode::Drop { tokens: 12_000 })));
    assert!(matches!(parse("/compact 0"), Some(Command::BadArgument(c, _)) if c == "compact"));
    assert!(matches!(parse("/compact nonsense"), Some(Command::BadArgument(c, _)) if c == "compact"));
}

#[test]
fn cut_target() {
    assert_eq!(parse("/cut 50k"), Some(Command::Compact(nexo_core::agent::CompactMode::CutTarget { tokens: 50_000 })));
}

#[test]
fn cut_drop() {
    assert_eq!(parse("/cut -80k"), Some(Command::Compact(nexo_core::agent::CompactMode::CutDrop { tokens: 80_000 })));
}

#[test]
fn cut_menu() {
    assert_eq!(parse("/cut"), Some(Command::Compact(nexo_core::agent::CompactMode::Cut)));
    assert!(matches!(parse("/cut summary"), Some(Command::BadArgument(..))));
    assert!(names_listed().contains(&"cut".to_string()) && names_listed().contains(&"compact".to_string()));
    assert!(grouped().iter().any(|(_, i)| COMMANDS[*i].name == "cut"));
}

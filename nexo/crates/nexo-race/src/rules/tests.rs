use super::*;

#[test]
fn english_instructions_are_rules() {
    for l in [
        "Never use unwrap in library code.",
        "always run cargo fmt before you commit",
        "Please don't touch the tests.",
        "Do not add new dependencies",
        "From now on, answer in English.",
        "Remember to update the changelog",
        "I want you to keep the public API stable",
        "I don't want any emoji in the output",
        "I'd rather you used tabs",
        "Use anyhow, not Box<dyn Error>",
        "Make sure every function has a doc comment",
        "Only touch files under src/",
        "Keep the replies short",
        "Commits must be signed",
        "Avoid global state",
        "Prefer iterators over index loops",
        "Whenever you change the schema, bump the version",
        "No more println debugging",
        "Stop adding comments to every line",
    ] {
        assert!(is_rule(l), "{l}");
    }
}

#[test]
fn spanish_instructions_are_rules() {
    for l in [
        "Nunca uses unwrap",
        "siempre responde en español",
        "Jamás borres la carpeta de datos",
        "Recuérdalo: los tests no se tocan",
        "recuerda pasar clippy",
        "A partir de ahora escribe los commits en inglés",
        "Debes usar rustfmt",
        "tienes que comentar en español",
        "No hagas push sin preguntar",
        "no uses println",
        "No quiero dependencias nuevas",
        "No vuelvas a tocar el README",
        "Usa tabs, no espacios",
        "Evita los clones innecesarios",
        "Deja de añadir comentarios",
        "Quiero que los nombres sean en inglés",
        "Prefiero funciones cortas",
        "Ten en cuenta que el servidor es Windows",
        "Ojo con los permisos",
        "Importante: el código en inglés",
        "En vez de println usa tracing",
        "Solo cambia el fichero main.rs",
        "Únicamente en la rama dev",
        "Cuidado con los acentos",
        "prohibido usar unsafe",
    ] {
        assert!(is_rule(l), "{l}");
    }
}

#[test]
fn questions_requests_and_acks_are_not_rules() {
    for l in [
        "ok",
        "Sí.",
        "gracias!",
        "Vale",
        "yes",
        "Thanks",
        "Can you always use tabs?",
        "¿Por qué nunca pasa el test?",
        "Fix the failing test in parser.rs",
        "Arregla el test que falla en parser.rs",
        "I don't know why it fails",
        "The test always fails on Windows",
        "el test siempre falla",
        "I've never seen this error before",
        "> never use this function",
        "let x = never_used();",
        "",
    ] {
        assert!(!is_rule(l), "{l}");
    }
}

#[test]
fn a_weak_cue_needs_a_short_line() {
    assert!(is_rule("Keep the replies short"));
    let long = format!("Keep {} going", "the build log that the job printed and ".repeat(5));
    assert!(!is_rule(&long));
    let strong = format!("Never {} again", "touch the build log that the job printed and ".repeat(5));
    assert!(is_rule(&strong));
}

#[test]
fn code_blocks_are_not_read_for_rules() {
    let text = "Here is the log:\n```\nnever returns\nalways = 1\n```\nNever use unwrap.";
    assert_eq!(rules_in(text), vec!["Never use unwrap.".to_string()]);
}

#[test]
fn a_long_request_gives_only_its_rule_sentences() {
    let line = "Now run the audit tool and fix every problem it reports, until it exits with code 0 and nothing \
                    else is printed on the console. Can you also check the logs? The tests must still pass.";
    assert_eq!(rules_in(line), vec!["The tests must still pass.".to_string()]);
    assert_eq!(rules_in("Fix the bug. Never push."), vec!["Never push.".to_string()]);
}

#[test]
fn a_plain_task_request_is_not_a_rule() {
    for l in [
        "Implement docs/spec/01-restock.md. Add tests for it and make sure all the tests pass.",
        "Add a test for the parser and make sure it passes",
        "Now run the linter and fix every problem it reports, without editing its config",
        "Ahora ejecuta los tests y asegúrate de que pasan, solo los de integración",
        "Implementa la función y tiene que compilar",
    ] {
        assert!(rules_in(l).is_empty(), "{l}");
    }
    let l = "Implement docs/spec/02-reserve.md, with tests in a new file; all the tests must pass.";
    assert_eq!(rules_in(l), vec!["all the tests must pass.".to_string()]);
    assert!(is_rule("Fix the parser and never touch the lexer"));
    assert!(is_rule("Ahora corrige el parser y no toques el lexer"));
    assert!(is_rule("Escribe los commits en inglés"));
}

#[test]
fn a_long_rule_is_cut_not_dropped() {
    let line = format!("Never {}", "x".repeat(800));
    let r = rules_in(&line);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].chars().count(), RULE_CHARS);
    assert!(r[0].ends_with('…'));
    assert_eq!(clip("Never do that"), "Never do that");
}

#[test]
fn the_same_rule_twice_is_kept_once() {
    let mut rs = Rules { turn: 1, ..Default::default() };
    rs.add(0, "Never use unwrap.".into(), false);
    rs.turn = 4;
    rs.add(9, "never  use unwrap".into(), false);
    rs.add(9, "Nunca uses unwrap".into(), false);
    assert_eq!(rs.list.len(), 2);
    assert_eq!((rs.list[0].turn, rs.list[0].msg), (1, Some(0)));
}

#[test]
fn a_rule_the_person_gives_after_the_agent_noted_it_is_the_persons() {
    // in place (it is the last one) and moved to the end (another rule came in between)
    for between in [false, true] {
        let mut rs = Rules { turn: 1, ..Default::default() };
        rs.add(1, "Use four spaces.".into(), true);
        assert!(rs.text(|_| true).contains(&format!("turn 1, {OWN_NOTE}: Use four spaces.")));
        if between {
            rs.add(2, "Never delete the logs.".into(), false);
        }
        rs.turn = 3;
        rs.add(5, "use four spaces".into(), false);
        let t = rs.text(|_| true);
        assert!(!t.contains(OWN_NOTE), "{t}");
        assert!(t.contains(&format!("turn {}: Use four spaces.", if between { 3 } else { 1 })), "{t}");
        // and the agent noting it again does not take it back
        rs.add(7, "Use four spaces.".into(), true);
        assert!(!rs.text(|_| true).contains(OWN_NOTE));
    }
}

#[test]
fn rules_are_listed_in_the_order_given() {
    let mut rs = Rules { turn: 2, ..Default::default() };
    rs.add(3, "Always use tabs".into(), false);
    rs.turn = 7;
    rs.add(20, "Use spaces, not tabs".into(), false);
    rs.add(21, "Use four spaces.".into(), true);
    let t = rs.text(|_| true);
    let (a, b) = (t.find("turn 2: Always use tabs").unwrap(), t.find("turn 7: Use spaces, not tabs").unwrap());
    assert!(a < b, "{t}");
    assert!(t.contains(&format!("turn 7, {OWN_NOTE}: Use four spaces.")));
    assert!(!OWN_NOTE.contains(": "));
    assert!(t.contains("the later one wins"));
    assert_eq!(rs.text(|_| false), "");
}

#[test]
fn a_rewritten_history_carries_every_rule() {
    let mut rs = Rules { turn: 3, ..Default::default() };
    rs.add(5, "Never push".into(), false);
    let mut c = rs.carried();
    assert_eq!(c.list[0].msg, None);
    assert_eq!(c.turn, 3);
    c.add(1, "never push".into(), false);
    assert_eq!((c.list.len(), c.list[0].msg, c.list[0].turn), (1, Some(1), 3), "found again: tied anew");
}

#[test]
fn a_carried_rule_given_again_in_a_new_message_moves_past_what_withdrew_it() {
    let mut rs = Rules { turn: 2, ..Default::default() };
    rs.add(3, "Never push to main.".into(), false);
    rs.add(5, "You may push to main from now on.".into(), false);
    let mut c = rs.clone().carried();
    // the rewritten history is read anew: both are found where they were
    c.replay = true;
    c.add(1, "Never push to main.".into(), false);
    c.add(2, "You may push to main from now on.".into(), false);
    assert_eq!(c.list[0].text, "Never push to main.");
    // the history the harness rewrote dropped the first; the person gives it again
    let mut c = rs.carried();
    c.replay = true;
    c.add(2, "You may push to main from now on.".into(), false);
    c.replay = false;
    c.turn = 5;
    c.add(9, "Never push to main.".into(), false);
    assert_eq!((c.list[1].text.as_str(), c.list[1].turn, c.list[1].msg), ("Never push to main.", 5, Some(9)));
}

#[test]
fn a_fault_report_is_not_a_rule_without_a_firm_cue_or_an_order() {
    for l in [
        "The parser returns None instead of an error",
        "Every time I run the tests they fail",
        "Whenever I open it, it crashes",
        "This is an important bug",
        "no more errors now",
        "It only fails on CI",
        "El test falla sin motivo",
        "Solo falla en Windows",
        "the lint rules fail",
        "It crashes, but never on Linux",
        "On Linux, build fails every time",
        "Always fails on CI",
        "Nunca falla en Linux",
    ] {
        assert!(!is_rule(l), "{l}");
    }
    for l in [
        "Whenever a test fails, fix it before moving on",
        "Never swallow errors",
        "Always fix failing tests first",
        "Don't commit code with errors",
        "Make sure the build has no errors",
        "Use tabs instead of spaces",
        "Every time you touch the parser, run its tests",
        "The build is broken, so never push to main",
        "Nunca ignores los errores",
        "Si falla un test, no hagas commit",
        "Never panic in library code",
        "Don't fail silently",
        "Always crash loudly on bad input",
    ] {
        assert!(is_rule(l), "{l}");
    }
}

#[test]
fn do_not_after_a_subject_describes() {
    for l in ["We don't have CI yet", "Users don't see the button", "The tests do not cover it"] {
        assert!(!is_rule(l), "{l}");
    }
    for l in ["Don't use unwrap", "Please don't touch main", "and don't push to main", "you don't push to main"] {
        assert!(is_rule(l), "{l}");
    }
}

#[test]
fn a_line_that_withdraws_a_rule_is_kept_as_one() {
    for l in [
        "Forget the tabs rule",
        "you can use unwrap now",
        "You can now push to main",
        "ya puedes usar unwrap",
        "olvida lo de los tabs",
        "ya no hace falta que pases clippy",
        "You no longer need to sign the commits",
        "scratch that",
    ] {
        assert!(is_rule(l), "{l}");
    }
    for l in ["you can see the error in the log", "you can see the error in the log now", "ya puedes probarlo"] {
        assert!(!is_rule(l), "{l}");
    }
}

#[test]
fn a_rule_given_again_after_others_moves_to_the_end() {
    let mut rs = Rules { turn: 2, ..Default::default() };
    rs.add(3, "Never use unwrap.".into(), false);
    rs.turn = 5;
    rs.add(9, "you can use unwrap now".into(), false);
    rs.turn = 8;
    rs.add(15, "never use unwrap".into(), false);
    let t = rs.text(|_| true);
    assert!(t.find("turn 5: you can use unwrap now").unwrap() < t.find("turn 8: Never use unwrap.").unwrap(), "{t}");
    assert_eq!(rs.list.len(), 2);
    // carried over a rewrite and found again in a summary: it keeps its place
    let mut c = rs.carried();
    c.turn = 9;
    c.replay = true;
    c.add(1, "you can use unwrap now".into(), false);
    assert_eq!((c.list[0].turn, c.list[1].turn, c.list[0].msg), (5, 8, Some(1)), "{:?}", c.list);
}

#[test]
fn host_blocks_and_log_lines_give_no_rules() {
    let text = "<system-reminder>\nNever use tabs.\nYou must answer in French.\n</system-reminder>\n\
                    <command-output>Always run the linter</command-output>\n\
                    ERROR: not allowed to write /etc/x\n\
                    2026-11-04 10:00:01 must restart the worker\n\
                    [INFO] make sure the cache is warm\n\
                    error: you must not borrow twice\n\
                    warning: never used variable\n\
                    Warning: never push on Fridays.";
    assert_eq!(rules_in(text), vec!["Warning: never push on Fridays.".to_string()]);
    // the person's own markup opens no block: the line after it still counts
    assert_eq!(rules_in("<p>\nNever use tabs."), vec!["Never use tabs.".to_string()]);
    // nor does a self-closing component, in a code block or out of it
    let text = "In App.vue I have:\n```vue\n<router-view />\n```\n<el-button />\nNever use the options API.";
    assert_eq!(rules_in(text), vec!["Never use the options API.".to_string()]);
}

#[test]
fn a_spanish_verb_after_y_or_que_describes() {
    for l in ["El build lee config.toml y escribe el resultado en dist/", "El servidor que usa nginx va lento"] {
        assert!(!is_rule(l), "{l}");
    }
    for l in ["Usa tabs", "Por favor, usa tabs", "por favor usa tabs", "Ahora escribe los tests en inglés"] {
        assert!(is_rule(l), "{l}");
    }
}

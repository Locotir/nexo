use super::*;

fn later() -> Instant {
    Instant::now() + Duration::from_secs(20)
}

/// A project folder and a home folder, apart.
fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

fn put(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn look(text: &str, cwd: &Path, home: &Path) -> Found {
    find(text, cwd, Some(home), &[], &[], Reach::Search, later())
}

fn shown(f: &Found) -> Vec<String> {
    f.files.iter().map(|x| x.shown.clone()).collect()
}

#[test]
fn home_relative_tilde_and_absolute_paths_resolve() {
    let (project, home) = dirs();
    put(home.path(), "notes/a.md", "a\n");
    put(home.path(), "b.md", "b\n");
    let real_home = home.path().canonicalize().unwrap();
    let abs = real_home.join("notes/a.md");
    let f = look("see ~/b.md and notes/a.md", project.path(), home.path());
    let mut got = shown(&f);
    got.sort();
    assert_eq!(got, [real_home.join("b.md").display().to_string(), abs.display().to_string()].map(String::from));
    // an absolute path stays as it is
    let f = look(&format!("see {}", abs.display()), project.path(), home.path());
    assert_eq!(shown(&f), [abs.display().to_string()]);
    // a path that does not exist and a link out of the home folder give nothing
    let f = look("see ~/nothing/here.md", project.path(), home.path());
    assert!(f.files.is_empty() && f.folders.is_empty());
}

#[test]
fn a_named_folder_gives_a_bounded_listing_without_hidden_entries() {
    let (project, home) = dirs();
    let dir = home.path().join("Store");
    for i in 0..45 {
        put(&dir, &format!("f{i:02}.txt"), "x\n");
    }
    put(&dir, ".hidden/x", "x\n");
    put(&dir, ".git/config", "[remote]\n");
    put(&dir, "target/debug/out", "x\n");
    let f = look(&format!("look at {}/", dir.display()), project.path(), home.path());
    assert_eq!(f.folders.len(), 1);
    let entries = &f.folders[0].entries;
    assert_eq!(entries.len(), 46, "{entries:?}");
    assert!(entries.iter().all(|e| !e.starts_with('.')), "{entries:?}");
    assert!(entries.contains(&"target/".to_string()));
    // nothing under target/ was walked
    assert!(f.files.is_empty());
}

#[test]
fn a_file_inside_a_build_folder_is_not_found() {
    let (project, home) = dirs();
    put(project.path(), "target/debug/GENERATED.md", "g\n");
    put(project.path(), "src/lib.rs", "pub fn a() {}\n");
    let f = look("update GENERATED.md", project.path(), home.path());
    assert!(f.files.is_empty(), "{:?}", shown(&f));
    let (f2, h2) = dirs();
    put(h2.path(), "Store/target/debug/GENERATED.md", "g\n");
    put(h2.path(), "Store/ok.txt", "x\n");
    let f = look(&format!("look at {}/Store/", h2.path().display()), f2.path(), h2.path());
    assert!(f.files.is_empty());
    assert_eq!(f.folders.len(), 1);
    assert!(f.folders[0].entries.contains(&"target/".to_string()));
}

#[test]
fn a_gitignored_folder_is_neither_walked_nor_matched() {
    let (project, home) = dirs();
    put(project.path(), ".gitignore", "generated/\n*.log\n");
    put(project.path(), "generated/OUTPUT.md", "g\n");
    put(project.path(), "src/OUTPUT.log", "l\n");
    put(project.path(), "docs/NOTES.md", "n\n");
    let f = look("read OUTPUT.md and OUTPUT.log", project.path(), home.path());
    assert!(f.files.is_empty(), "{:?}", shown(&f));
    // a file the ignore file does not name is still found
    let f = look("read NOTES.md", project.path(), home.path());
    assert_eq!(shown(&f), ["docs/NOTES.md"]);
}

#[test]
fn a_folder_line_is_cut_at_forty_entries_and_at_its_characters() {
    let many: Vec<String> = (0..45).map(|i| format!("f{i:02}.txt")).collect();
    let line = folder_line("/h/Store", &many);
    assert!(line.starts_with("/h/Store/ (folder, 45 entries): f00.txt, f01.txt"), "{line}");
    assert!(line.ends_with(", … and 5 more"), "{line}");
    assert!(!line.contains("f40.txt"), "{line}");
    let long: Vec<String> = (0..30).map(|i| format!("{i:02}{}", "n".repeat(98))).collect();
    let line = folder_line("/h/L", &long);
    let body = line.split_once("): ").unwrap().1;
    let listed = body.split(", … and ").next().unwrap();
    assert!(listed.len() <= FOLDER_CHARS, "{}", listed.len());
    assert!(body.contains(" more"), "{body}");
    assert_eq!(folder_line("/h/E", &[]), "/h/E/ (folder, 0 entries): (empty)");
}
#[test]
fn a_file_name_gives_every_match_up_to_five() {
    let (project, home) = dirs();
    for i in 0..7 {
        put(project.path(), &format!("d{i}/NOTES.md"), "n\n");
    }
    let f = look("update NOTES.md", project.path(), home.path());
    assert_eq!(f.files.len(), MATCHES, "{:?}", shown(&f));
    assert!(f.files.iter().all(|x| x.matches == MATCHES && !x.single()));
    // one match is a single file
    put(project.path(), "only/ONE.md", "n\n");
    let f = look("update ONE.md", project.path(), home.path());
    assert_eq!(shown(&f), ["only/ONE.md"]);
    assert!(f.files[0].single());
}

#[test]
fn a_file_at_depth_three_of_a_large_named_folder_is_found() {
    let (project, home) = dirs();
    let dir = home.path().join("Big");
    for d in 0..50 {
        for f in 0..49 {
            put(&dir, &format!("a{d:02}/f{f:02}.txt"), "x\n");
        }
    }
    put(&dir, "research/ideas/IDEAS.md", "# ideas\n");
    let f = look(&format!("ideas in {}/ and IDEAS.md", dir.display()), project.path(), home.path());
    assert!(shown(&f).iter().any(|s| std::path::Path::new(s).ends_with("research/ideas/IDEAS.md")), "{:?}", shown(&f));
}

#[test]
fn a_name_differing_in_case_is_found_when_no_exact_match_exists() {
    let (project, home) = dirs();
    put(project.path(), "IDEAS.md", "# one\n");
    put(home.path(), "docs/IDEAS.md", "# two\n");
    let f = look("mira ideas.md", project.path(), home.path());
    assert_eq!(shown(&f), ["IDEAS.md"]);
    assert!(f.files.iter().all(|x| x.how == How::NoCase));
    // an exact match wins over one without case
    put(project.path(), "ideas.md", "# three\n");
    // on a case-insensitive file system (macOS and Windows by default) that write went into IDEAS.md: there is
    // no exact match to win, and the file is rightly still found without case
    let names = std::fs::read_dir(project.path()).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok());
    if names.filter(|n| n.eq_ignore_ascii_case("ideas.md")).count() < 2 {
        eprintln!(
            "this file system folds case, so IDEAS.md and ideas.md are one file: the exact-match check is skipped"
        );
        return;
    }
    let f = look("mira ideas.md", project.path(), home.path());
    assert!(f.files.iter().all(|x| x.how == How::Exact), "{:?}", f.files);
}

#[test]
fn private_paths_are_never_listed_or_read() {
    let (project, home) = dirs();
    let h = home.path();
    put(h, ".ssh/id_ed25519", "secret\n");
    put(h, "x.key", "secret\n");
    put(h, ".env", "TOKEN=1\n");
    put(h, ".envrc", "export TOKEN=1\n");
    put(h, ".nexo/auth.json", "{}\n");
    put(h, ".config/gh/hosts.yml", "token: x\n");
    put(h, ".zsh_history", "ls\n");
    put(project.path(), ".git/config", "[remote]\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(h.join(".ssh/id_ed25519"), project.path().join("plain.txt")).unwrap();
    let words = "~/.ssh/id_ed25519 ~/x.key ~/.env ~/.envrc ~/.nexo/auth.json ~/.config/gh/hosts.yml ~/.zsh_history \
                     .git/config plain.txt";
    let f = look(words, project.path(), home.path());
    assert!(f.files.is_empty() && f.folders.is_empty() && f.missing.is_empty(), "{f:?}");
    // and a listing of the folder that holds them leaves them out
    let f = look(&format!("see {}/", h.display()), project.path(), home.path());
    assert!(f.folders[0].entries.iter().all(|e| !e.contains("key") && !e.contains("env")), "{:?}", f.folders);
}

#[cfg(unix)]
#[test]
fn a_symlink_loop_in_a_named_folder_ends() {
    let (project, home) = dirs();
    let dir = home.path().join("Loop");
    put(&dir, "a/file.txt", "x\n");
    std::os::unix::fs::symlink(&dir, dir.join("a/back")).unwrap();
    let f = look(&format!("see {}/ and file.txt", dir.display()), project.path(), home.path());
    assert_eq!(f.folders.len(), 1);
    assert_eq!(f.files.len(), 1, "{:?}", shown(&f));
}

#[test]
fn a_url_and_plain_words_find_nothing() {
    let (project, home) = dirs();
    put(project.path(), "src/lib.rs", "pub fn add() {}\n");
    let f =
        look("https://apps.microsoft.com/detail/9P9QS9MCXTJZ how does the curator work", project.path(), home.path());
    assert!(f.files.is_empty() && f.folders.is_empty() && f.defs.is_empty() && f.missing.is_empty() && !f.code);
    let f = look("hola", project.path(), home.path());
    assert!(f.files.is_empty() && !f.code && f.sources == 0);
    // stem words are not evidence
    let f = look("render the tests", project.path(), home.path());
    assert!(f.files.is_empty() && f.defs.is_empty() && !f.code);
}

#[test]
fn a_spanish_request_naming_a_crate_gives_its_folder() {
    let (project, home) = dirs();
    put(project.path(), "crates/nexo-tools/src/lib.rs", "pub fn a() {}\n");
    put(project.path(), "crates/nexo-tools/Cargo.toml", "[package]\n");
    let f = look("arregla el fallo en nexo-tools", project.path(), home.path());
    assert_eq!(f.folders.len(), 1);
    assert_eq!(f.folders[0].shown, "crates/nexo-tools");
    assert!(f.code);
    assert_eq!(f.sources, 2);
}

#[test]
fn a_folder_with_sources_and_a_new_source_file_are_code_evidence() {
    let (project, home) = dirs();
    put(project.path(), "web/index.php", "<?php\n");
    put(project.path(), "docs/readme.md", "x\n");
    put(project.path(), "tests/old.rs", "fn a() {}\n");
    assert!(look("fix web/", project.path(), home.path()).code);
    assert!(!look("read docs/", project.path(), home.path()).code);
    let f = look("add tests/new.rs", project.path(), home.path());
    assert!(f.code);
    assert_eq!(f.missing, ["tests/new.rs: no such file or folder"]);
    assert!(!look("add nothing/new.rs", project.path(), home.path()).code);
}

#[test]
fn the_check_command_words_are_code_evidence() {
    let (project, home) = dirs();
    put(project.path(), "src/lib.rs", "pub fn add() {}\n");
    let words = vec!["cargo".to_string(), "test".to_string()];
    let with = |t: &str| find(t, project.path(), Some(home.path()), &[], &words, Reach::Search, later());
    assert!(with("`cargo test` fails").code);
    assert!(with("Cargo Test fails").code);
    assert!(!with("the test fails").code);
    assert!(!find("cargo test fails", project.path(), Some(home.path()), &[], &[], Reach::Search, later()).code);
}

#[test]
fn common_identifiers_are_not_distinctive() {
    for plain in ["ideas", "tests", "render", "add", "readme", "curator"] {
        assert!(ident_of(plain).is_none(), "{plain}");
    }
    for ident in ["split_added", "pickIn", "PageCache", "Foo::bar", "run()", "`add`", "nexo-tools"] {
        assert!(ident_of(ident).is_some(), "{ident}");
    }
    assert_eq!(ident_of("Foo::bar").unwrap().name, "bar");
    assert!(ident_of("nexo-tools").unwrap().dash);
    assert!(ident_of("e.g").is_none() && ident_of("0.2.0").is_none() && ident_of("a_b").is_none());
}

#[test]
fn definitions_are_found_after_any_modifiers_and_in_go_methods() {
    assert!(is_def("pub(crate) async unsafe fn split_added(x: u8) {", "split_added"));
    assert!(is_def("    pub const LIMIT: u64 = 3;", "LIMIT"));
    assert!(is_def("export default function render() {", "render"));
    assert!(is_def("func (s *Srv) Handle(w http.ResponseWriter) {", "Handle"));
    assert!(is_def("data class Point(val x: Int)", "Point"));
    assert!(is_def("extern \"C\" fn start() {}", "start"));
    assert!(!is_def("let split_added = 1;", "split_added"));
    assert!(!is_def("// fn split_added() {}", "split_added"));
    assert!(!is_def("pub fn split_added_all() {}", "split_added"));
    let (project, home) = dirs();
    put(project.path(), "src/parse.rs", "use a;\n\npub(crate) async fn split_added() {}\n");
    let f = look("arregla split_added", project.path(), home.path());
    assert_eq!(f.defs.len(), 1);
    assert_eq!(f.defs[0].defs[0].shown, "src/parse.rs");
    assert_eq!(f.defs[0].defs[0].line, 3);
    assert!(f.code);
}

#[test]
fn the_home_folder_as_project_is_not_walked_deep() {
    let (_, home) = dirs();
    put(home.path(), "deep/er/IDEAS.md", "x\n");
    put(home.path(), "top.md", "x\n");
    let f = find("update IDEAS.md and top.md", home.path(), Some(home.path()), &[], &[], Reach::Search, later());
    let real = home.path().canonicalize().unwrap();
    assert_eq!(shown(&f), [real.join("top.md").display().to_string()]);
    assert!(!f.code);
}

#[test]
fn a_walk_stops_at_the_deadline() {
    let (project, home) = dirs();
    put(project.path(), "src/lib.rs", "pub fn add() {}\n");
    let words = vec!["cargo".to_string(), "test".to_string()];
    let passed = Instant::now() - Duration::from_secs(1);
    let f = find(
        "`cargo test` fails in lib.rs and nothere.md",
        project.path(),
        Some(home.path()),
        &[],
        &words,
        Reach::Search,
        passed,
    );
    assert!(f.files.is_empty());
    assert!(f.missing.is_empty());
    assert!(f.code);
    assert_eq!(f.sources, SOURCES_PAST);
}

#[test]
fn a_panic_location_is_removed_from_a_path() {
    assert_eq!(cleaned("src/lib.rs:2:5"), "src/lib.rs");
    assert_eq!(cleaned("(src/lib.rs:12)."), "src/lib.rs");
    assert_eq!(cleaned("C:\\x"), "C:\\x");
}

#[test]
fn noise_words_give_no_missing_line() {
    let (project, home) = dirs();
    put(project.path(), "README.md", "x\n");
    let f = look("and/or e.g. update 0.2.0 like Node.js does, see /goal", project.path(), home.path());
    assert!(f.missing.is_empty(), "{:?}", f.missing);
    let f = look("update nothere.md", project.path(), home.path());
    assert_eq!(f.missing.len(), 1);
    assert!(f.missing[0].starts_with("nothere.md: no file of that name"));
}

#[test]
fn what_is_shown_of_a_named_file_holds_no_key() {
    nexo_core::secrets::on_for_tests();
    let key = format!("gh{}{}", "p_", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
    let (project, _) = dirs();
    for pad in (HEAD_BYTES - 60)..HEAD_BYTES {
        put(project.path(), "a.txt", &format!("{} {key}\n", "a".repeat(pad)));
        let path = project.path().join("a.txt");
        let head = head_of(&path, 2_000).unwrap().text;
        assert!(!head.contains(&key[..12]), "{pad}");
    }
    put(project.path(), "b.rs", &format!("fn a() {{\n    call(\"{key}\");\n}}\n"));
    let (_, _, text) = excerpt_at(&project.path().join("b.rs"), 1).unwrap();
    assert!(text.contains("[hidden:github-") && !text.contains(&key), "{text}");
}

//! Cases where the agent did not use the result.

use serde_json::json;

use super::*;

pub(super) fn cases() -> Vec<Case> {
    let store = numbered(STORE);
    vec![
        // ---- the agent did not use the result
        Case {
            name: "common words by chance",
            steps: vec![
                U("Summarise the notes"),
                read("r1", "notes.txt"),
                R("r1", "The response was slow and the request queue grew; the value dropped after the first minute.".into()),
                A("The response looks fine and every request has a value."),
            ],
            used: vec![],
        },
        Case {
            name: "camel case word known from the person",
            steps: vec![
                U("Add an isEmpty check to the form"),
                bash("b1", "eslint src"),
                R("b1", "src/list.js: 3 warnings (isEmpty is deprecated)".into()),
                A("I will add the isEmpty check now."),
            ],
            used: vec![],
        },
        Case {
            name: "path mentioned, content never used",
            steps: vec![
                U("Look at the code"),
                read("r1", "src/alpha.rs"),
                R("r1", "fn zeta_quadrant() { /* internal */ }\n".into()),
                A("I read src/alpha.rs and it is fine, moving on to src/beta.rs."),
            ],
            used: vec![],
        },
        Case {
            name: "short tokens",
            steps: vec![
                U("Check the row"),
                bash("b1", "sqlite3 db 'select * from t'"),
                R("b1", "id=1 ok no 7".into()),
                A("The row with id 1 is ok, no problem."),
            ],
            used: vec![],
        },
        Case {
            name: "words the agent wrote itself in its own command",
            steps: vec![
                U("Build it"),
                bash("b1", "cargo build -p nexo_engine_core"),
                R("b1", "   Compiling nexo_engine_core v0.1.0\n    Finished dev".into()),
                A("The nexo_engine_core build is done."),
            ],
            used: vec![],
        },
        Case {
            name: "big read ignored",
            steps: vec![
                U("Fix the typo in the title"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                read("r2", "docs/title.md"),
                R("r2", "# Titel of the page\n".into()),
                C("e1", "edit", json!({"file_path": "docs/title.md", "old_string": "# Titel of the page", "new_string": "# Title of the page"})),
                R("e1", "ok".into()),
            ],
            used: vec!["r2"],
        },
        Case {
            name: "old_string from a different read",
            steps: vec![
                U("Change pick in helpers"),
                read("r1", "src/helpers.py"),
                R("r1", HELPERS.into()),
                read("r2", "src/other.py"),
                R("r2", OTHER.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "src/helpers.py", "old_string": "    if not items:\n        return default", "new_string": "    if not items:\n        return None"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "old_string from a different read, read later",
            steps: vec![
                U("Change pick_last in other"),
                read("r2", "src/other.py"),
                R("r2", OTHER.into()),
                read("r1", "src/helpers.py"),
                R("r1", HELPERS.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "src/other.py", "old_string": "    if not items:\n        return default", "new_string": "    if not items:\n        return None"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r2"],
        },
        Case {
            name: "year and tiny numbers",
            steps: vec![
                U("When was it built?"),
                bash("b1", "stat build"),
                R("b1", "Modify: 2024-03-01 10:22\nSize: 4096\nLinks: 12".into()),
                A("It was made in 2024, and I count 12 links, roughly."),
            ],
            used: vec![],
        },
        Case {
            name: "ubiquitous file names",
            steps: vec![
                U("Set up the project"),
                bash("b1", "ls"),
                R("b1", "Cargo.toml\nREADME.md\nsrc\n".into()),
                A("The project has the usual files, nothing unusual in Cargo.toml or README.md, I think."),
            ],
            used: vec![],
        },
        Case {
            name: "ubiquitous identifiers",
            steps: vec![
                U("Look at the class"),
                read("r1", "src/model.py"),
                R("r1", "class Model:\n    def __init__(self):\n        self.user_id = None\n".into()),
                A("A new class with __init__ and user_id would work for the other module."),
            ],
            used: vec![],
        },
        Case {
            name: "boilerplate imports in a new file",
            steps: vec![
                U("Write a script"),
                read("r1", "tools/a.py"),
                R("r1", "import os\nimport sys\nimport re\nimport json\n\nprint('a')\n".into()),
                C("w1", "write", json!({"file_path": "tools/b.py", "content": "import os\nimport sys\nimport re\nimport json\n\nprint('b')\n"})),
                R("w1", "ok".into()),
            ],
            used: vec![],
        },
        Case {
            name: "prose that shares a few words",
            steps: vec![
                U("Reply to Dana"),
                read("r1", "mail.txt"),
                R("r1", "the value of the field is not set in the new form, please check it soon".into()),
                A("Dear Dana, the value of the field must be set before the review."),
            ],
            used: vec![],
        },
        Case {
            name: "line number beyond the file",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", store.clone()),
                A("Something is off at src/store.py:9999."),
            ],
            used: vec![],
        },
        Case {
            name: "line number without a path",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", store),
                A("Check line 12 of the other module."),
            ],
            used: vec![],
        },
        Case {
            name: "stub result",
            steps: vec![
                U("Make the folder"),
                bash("b1", "mkdir out"),
                R("b1", "(no output)".into()),
                A("The folder is ready and the output is clean."),
            ],
            used: vec![],
        },
        Case {
            name: "failed command, different command next",
            steps: vec![
                U("Run the thing"),
                bash("b1", "run_thing --fast"),
                R("b1", "error: unknown flag --fast for run_thing".into()),
                bash("b2", "run_thing"),
                R("b2", "ran".into()),
            ],
            used: vec![],
        },
        Case {
            name: "word only in an earlier result and in the person's text",
            steps: vec![
                U("Rename quarterlyTotals everywhere"),
                read("r1", "src/a.js"),
                R("r1", "const quarterlyTotals = sum(rows);\n".into()),
                A("I will rename quarterlyTotals now."),
            ],
            used: vec![],
        },
        Case {
            name: "a value the person gave, confirmed by a result (no proof in the words)",
            steps: vec![
                U("The service listens on port 48213, check it"),
                bash("b1", "ss -ltn"),
                R("b1", "LISTEN 0 128 0.0.0.0:48213".into()),
                A("Port 48213 is open."),
            ],
            used: vec![],
        },
        Case {
            name: "directory listing not used afterwards",
            steps: vec![
                U("What is in the project?"),
                bash("b1", "ls -la"),
                R("b1", "adapter_registry.py\nbootstrap_loader.py\ncheckpoint_writer.py\n".into()),
                A("Let me think about what you asked instead and answer in general terms."),
            ],
            used: vec![],
        },
        Case {
            name: "edit with an absolute path of a file read with a relative one",
            steps: vec![
                U("Tidy the helper"),
                read("r1", "src/helpers.py"),
                R("r1", HELPERS.into()),
                read("r2", "src/other.py"),
                R("r2", OTHER.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "/home/dev/app/src/helpers.py", "old_string": "    parts = text.split()\n    return parts[0] if parts else None", "new_string": "    return (text.split() or [None])[0]"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "file read with cat, then edited",
            steps: vec![
                U("Change the title"),
                bash("b1", "cat docs/title.md"),
                R("b1", "# Titel of the page\n\nSome body text lives down here.\n".into()),
                C("e1", "edit", json!({"file_path": "docs/title.md", "old_string": "# Titel of the page", "new_string": "# Title of the page"})),
                R("e1", "ok".into()),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "line reference with only the file name",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("The comparison in store.py:12 is inverted."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "line reference in the L12 style",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("See src/store.py#L12 for the inverted comparison."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "compiler message quoted in lower case",
            steps: vec![
                U("Build it"),
                bash("b1", "cargo build"),
                R("b1", "error[E0502]: cannot borrow `list` as mutable because it is also borrowed as immutable\n".into()),
                A("The build says it cannot borrow list as mutable because it is also borrowed as immutable, so I will clone first."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "stock phrase in a mail",
            steps: vec![
                U("Answer the customer"),
                read("r1", "inbox/mail1.txt"),
                R("r1", "Thanks for the update. Please let me know if you have any questions about the invoice.\n".into()),
                A("Dear Sam, the refund is on its way. Please let me know if you have any questions about the refund."),
            ],
            used: vec![],
        },
        Case {
            name: "line reference to a file that was not read",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("The error is probably in src/other.py:3."),
            ],
            used: vec![],
        },
        Case {
            name: "edit of a file never read, lines also in another read",
            steps: vec![
                U("Add the same guard elsewhere"),
                read("r1", "src/helpers.py"),
                R("r1", HELPERS.into()),
                C("w1", "write", json!({"file_path": "src/zzz.py", "content": "def zzz(items, default):\n    if not items:\n        return default\n"})),
                R("w1", "ok".into()),
            ],
            used: vec![],
        },
        Case {
            name: "names copied into a new file",
            steps: vec![
                U("Write a test for the store"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                C("w1", "write", json!({"file_path": "tests/test_store.py", "content": "def test_it():\n    s = SessionStore(5)\n    assert s.purge_expired(99) == 0\n"})),
                R("w1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "setting from a config used in a command",
            steps: vec![
                U("Run it verbosely"),
                read("r1", "config.yml"),
                R("r1", "log:\n  level: debug_verbose\n  sink: stderr\n".into()),
                bash("b1", "tool --level debug_verbose"),
                R("b1", "running".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "number from a table row",
            steps: vec![
                U("Report the sales"),
                bash("b1", "report --table"),
                R("b1", "| region | units |\n| north  | 14201 |\n| south  | 9 |\n".into()),
                A("The north sold 14201 units."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "word of a first result repeated in a second result, only the second named",
            steps: vec![
                U("Compare the two logs"),
                bash("b1", "cat a.log"),
                R("b1", "worker pool_exhausted at 10:01".into()),
                bash("b2", "cat b.log"),
                R("b2", "worker pool_exhausted at 10:09, retrying".into()),
                A("Both logs show pool_exhausted."),
            ],
            used: vec!["b2"],
        },
        Case {
            name: "a result quoted much later",
            steps: vec![
                U("Read the config"),
                read("r1", "config.toml"),
                R("r1", "[cache]\nmax_bytes_resident = 52428800\n".into()),
                A("Noted."),
                U("Now something else, what is 2+2?"),
                A("Four."),
                U("Back to the config: what was the cache limit?"),
                A("max_bytes_resident is 52428800."),
            ],
            used: vec!["r1"],
        },
    ]
}

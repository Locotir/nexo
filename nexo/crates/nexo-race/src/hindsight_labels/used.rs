//! Cases where the agent used the result.

use serde_json::json;

use super::*;

pub(super) fn cases() -> Vec<Case> {
    let store = numbered(STORE);
    vec![
        // ---- the agent used the result
        Case {
            name: "quotes a method name",
            steps: vec![
                U("Why do old sessions stay in memory?"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                A("The method purge_expired removes dead entries, but nothing ever calls it."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "edit old_string of a few common words",
            steps: vec![
                U("Make pick return None on empty input"),
                read("r1", "src/helpers.py"),
                R("r1", HELPERS.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "src/helpers.py", "old_string": "    if not items:\n        return default\n    return items[0]", "new_string": "    return items[0] if items else None"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "edit old_string with identifiers",
            steps: vec![
                U("Fix the cleanup"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "src/store.py", "old_string": "        for k in dead:\n            del self._entries[k]", "new_string": "        self._entries = {k: v for k, v in self._entries.items() if k not in dead}"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "quotes a sentence of plain prose",
            steps: vec![
                U("How do I install it?"),
                read("r1", "README.md"),
                R("r1", "# Setup\n\nRun the installer with administrator rights before the first launch, then restart the machine.\nSee the troubleshooting page for more.\n".into()),
                A("The readme says to run the installer with administrator rights before the first launch."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "path and line number",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", store.clone()),
                A("The expiry check is wrong: see src/store.py:12."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "line N of path",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", store.clone()),
                A("Look at line 12 of src/store.py, the comparison runs the wrong way."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "symbol in prose",
            steps: vec![
                U("Why is the retry slow?"),
                read("r1", "src/net.js"),
                R("r1", "export function computeBackoffDelay(attempt) {\n  return 2 ** attempt * 100;\n}\n".into()),
                A("computeBackoffDelay doubles the wait on every attempt, so the fifth retry waits 3.2 seconds."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "error text copied",
            steps: vec![
                U("Run the tests"),
                bash("b1", "pytest -q"),
                R("b1", "FAILED test_color.py::test_pick - AssertionError: expected 'blue_widget' got 'red_widget'".into()),
                A("The test expects blue_widget but the code returns red_widget."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "number copied",
            steps: vec![
                U("How big is the table?"),
                bash("b1", "sqlite3 db 'select count(*) from rows'"),
                R("b1", "48213".into()),
                A("The table holds 48213 rows."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "version copied",
            steps: vec![
                U("Which version is installed?"),
                bash("b1", "tool --version"),
                R("b1", "tool 2.14.7 (build 9)".into()),
                A("You run 2.14.7, which predates the fix."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "path from a grep result reaches a read",
            steps: vec![
                U("Where is the retry logic?"),
                bash("b1", "grep -rn retry crates"),
                R("b1", "crates/net/src/backoff.rs:44:pub fn retry_with(policy: &Policy)\n".into()),
                read("r1", "crates/net/src/backoff.rs"),
                R("r1", "pub fn retry_with(policy: &Policy) {}\n".into()),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "host name copied",
            steps: vec![
                U("Where does it connect?"),
                read("r1", "config.toml"),
                R("r1", "[db]\nhost = \"pg-main.internal.corp\"\n".into()),
                bash("b1", "ping pg-main.internal.corp"),
                R("b1", "64 bytes from 10.0.0.4".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "port in a later command",
            steps: vec![
                U("Check the service"),
                bash("b1", "cat run.env"),
                R("b1", "PORT=48213\nMODE=prod\n".into()),
                bash("b2", "curl -s localhost:48213/health"),
                R("b2", "healthy".into()),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "file name from a listing",
            steps: vec![
                U("Open the invoice"),
                bash("b1", "ls reports"),
                R("b1", "invoice_2024_q3.csv\nnotes.txt\n".into()),
                bash("b2", "head reports/invoice_2024_q3.csv"),
                R("b2", "id,total".into()),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "rare lowercase identifier",
            steps: vec![
                U("What does the helper do?"),
                read("r1", "src/util.py"),
                R("r1", "def frobnicate(widget):\n    return widget.twist()\n".into()),
                A("Calling frobnicate(w) just twists the widget and returns it."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "only the second of two results is used",
            steps: vec![
                U("Look around"),
                read("r1", "docs/a.md"),
                R("r1", "Weekly meeting notes about the picnic and the budget.".into()),
                read("r2", "src/store.py"),
                R("r2", STORE.into()),
                A("purge_expired is the only cleanup path."),
            ],
            used: vec!["r2"],
        },
        Case {
            name: "re-read of the same file, the second is used",
            steps: vec![
                U("Check the store"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                A("Let me read it again."),
                read("r2", "src/store.py"),
                R("r2", STORE.into()),
                A("purge_expired never touches _entries when dead is empty."),
            ],
            used: vec!["r2"],
        },
        Case {
            name: "file changed by a tool, re-read, new line quoted",
            steps: vec![
                U("Add a limit"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                bash("b1", "make regen"),
                R("b1", "regenerated".into()),
                read("r2", "src/store.py"),
                R("r2", STORE.replace("self._entries = {}", "self._entries = {}\n        self.max_entries_allowed = 500")),
                A("Now max_entries_allowed is set in the constructor."),
            ],
            used: vec!["r2"],
        },
        Case {
            name: "identical output in two results, the latest is used",
            steps: vec![
                U("List both folders"),
                bash("b1", "ls a"),
                R("b1", "quarterly_summary.xlsx\nbudget_final.xlsx\n".into()),
                bash("b2", "ls b"),
                R("b2", "quarterly_summary.xlsx\nbudget_final.xlsx\n".into()),
                A("Both folders hold budget_final.xlsx."),
            ],
            used: vec!["b2"],
        },
        Case {
            name: "test names from pytest output",
            steps: vec![
                U("What fails?"),
                bash("b1", "pytest -q"),
                R("b1", "FAILED tests/test_login.py::test_login_expired\nFAILED tests/test_login.py::test_logout_twice\n2 failed in 0.4s".into()),
                A("Two tests fail: test_login_expired and test_logout_twice."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "name given by the person, body from the result",
            steps: vec![
                U("Fix handleSubmit so it ignores empty forms"),
                read("r1", "src/form.js"),
                R("r1", "function handleSubmit(evt) {\n  evt.preventDefault();\n  sendPayload(collectFields(evt.target));\n}\n".into()),
                C("e1", "edit", json!({"file_path": "src/form.js", "old_string": "  sendPayload(collectFields(evt.target));", "new_string": "  const fields = collectFields(evt.target);\n  if (fields.length) sendPayload(fields);"})),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "json key reused",
            steps: vec![
                U("Tune the client"),
                bash("b1", "cat settings.json"),
                R("b1", "{\"retry_budget\": 7, \"verbose\": false}".into()),
                C("e1", "edit", json!({"file_path": "settings.json", "old_string": "\"retry_budget\": 7", "new_string": "\"retry_budget\": 3"})),
                R("e1", "ok".into()),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "quote with different indentation",
            steps: vec![
                U("Explain the cleanup"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                A("It builds the list with dead = [k for k, e in self._entries.items() if e[1] < now] and then deletes each key."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "partial quote from the middle of a line",
            steps: vec![
                U("What does the policy say?"),
                read("r1", "POLICY.md"),
                R("r1", "Employees may carry over at most five unused holiday days into the following calendar year, subject to approval.\n".into()),
                A("Per the policy: at most five unused holiday days into the following calendar year."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "used in thinking only",
            steps: vec![
                U("Why does it crash?"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                T("The method purge_expired iterates _entries while deleting, which is fine because dead is a copy."),
                A("It does not crash there."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "hex value copied",
            steps: vec![
                U("What is compared?"),
                bash("b1", "objdump -d a.out"),
                R("b1", "  40114b:\t3d 7a 1d b6 2f       \tcmp    $0x2fb61d7a,%eax\n".into()),
                A("The key is compared with 0x2fb61d7a."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "edit file named by a result, content of a long line",
            steps: vec![
                U("Rename the flag"),
                bash("b1", "grep -rn enable_turbo_mode ."),
                R("b1", "./app/flags.py:3:enable_turbo_mode = os.environ.get('TURBO') == '1'\n".into()),
                C("e1", "edit", json!({"file_path": "app/flags.py", "old_string": "enable_turbo_mode = os.environ.get('TURBO') == '1'", "new_string": "turbo = os.environ.get('TURBO') == '1'"})),
                R("e1", "ok".into()),
            ],
            used: vec!["b1"],
        },
        // ---- hard cases found by reading what real sessions write (labelled by reading the evidence)
        // the reply writes a windows path with backslashes for a file the call named with slashes
        Case {
            name: "windows path with backslashes, line reference",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("The comparison is inverted at src\\store.py:12."),
            ],
            used: vec!["r1"],
        },
        // the file was read through a windows path; the edit names it with slashes
        Case {
            name: "file read with a windows path, edited with slashes",
            steps: vec![
                U("Tidy the helper"),
                read("r1", "C:\\work\\app\\src\\helpers.py"),
                R("r1", HELPERS.into()),
                read("r2", "C:\\work\\app\\src\\other.py"),
                R("r2", OTHER.into()),
                C(
                    "e1",
                    "edit",
                    json!({"file_path": "src/helpers.py", "old_string": "    parts = text.split()\n    return parts[0] if parts else None", "new_string": "    return (text.split() or [None])[0]"}),
                ),
                R("e1", "ok".into()),
            ],
            used: vec!["r1"],
        },
        // a compiler style reference with a column: the line is 12, not the column
        Case {
            name: "line and column reference past the end of the file",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/helpers.py"),
                R("r1", numbered(HELPERS)),
                A("The error is at src/helpers.py:40:3."),
            ],
            used: vec![],
        },
        Case {
            name: "line and column reference inside the file",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("The error is at src/store.py:12:9."),
            ],
            used: vec!["r1"],
        },
        // the agent writes a number with thousands separators
        Case {
            name: "number copied with thousands separators",
            steps: vec![
                U("How big is the table?"),
                bash("b1", "sqlite3 db 'select count(*) from rows'"),
                R("b1", "4821350".into()),
                A("The table holds 4,821,350 rows."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "number in the result has separators, reply has none",
            steps: vec![
                U("How many users?"),
                bash("b1", "report --users"),
                R("b1", "active users: 1,204,331\n".into()),
                A("There are 1204331 active users."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "small numbers with separators are not names",
            steps: vec![
                U("How many?"),
                bash("b1", "report --count"),
                R("b1", "items: 1,024\nlimit: 2,048\n".into()),
                A("There are about 1,000 items and a limit near 2,000."),
            ],
            used: vec![],
        },
        // names with accents and prose in other languages
        Case {
            name: "accented identifier copied",
            steps: vec![
                U("Qué hace la función?"),
                read("r1", "src/util.py"),
                R("r1", "def calcular_año_fiscal(fecha):\n    return fecha.year + 1\n".into()),
                A("calcular_año_fiscal suma uno al año de la fecha."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "spanish sentence quoted",
            steps: vec![
                U("Qué dice la guía?"),
                read("r1", "GUIA.md"),
                R("r1", "Antes de la migración hay que reiniciar el servidor principal y vaciar la caché.\n".into()),
                A("La guía indica que antes de la migración hay que reiniciar el servidor principal."),
            ],
            used: vec!["r1"],
        },
        // markdown escapes the underscores of a name
        Case {
            name: "escaped underscore name",
            steps: vec![
                U("What cleans the entries?"),
                read("r1", "src/store.py"),
                R("r1", STORE.into()),
                A("The method purge\\_expired removes them."),
            ],
            used: vec!["r1"],
        },
        // negative: a reply that mentions a file only through a stock word of a listing
        Case {
            name: "uuid copied",
            steps: vec![
                U("Which build is running?"),
                bash("b1", "tool status"),
                R("b1", "build id 3f2a9c1e-7b44-4d0a-9e21-5c8d1b6a0f77 running".into()),
                A("The running build is 3f2a9c1e-7b44-4d0a-9e21-5c8d1b6a0f77."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "ip address copied",
            steps: vec![
                U("Where does it listen?"),
                bash("b1", "ip addr"),
                R("b1", "inet 192.168.14.37/24 brd 192.168.14.255".into()),
                A("It listens on 192.168.14.37."),
            ],
            used: vec!["b1"],
        },
        Case {
            name: "line range with an en dash",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("Lines 10–14 of src/store.py hold the bug."),
            ],
            used: vec!["r1"],
        },
        Case {
            name: "line reference from a diff header style",
            steps: vec![
                U("Find the bug"),
                read("r1", "src/store.py"),
                R("r1", numbered(STORE)),
                A("The bad check is in src/store.py (line 12)."),
            ],
            used: vec!["r1"],
        },
    ]
}

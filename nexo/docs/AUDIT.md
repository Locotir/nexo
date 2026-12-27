# Sharing sessions and the audit log

Both stay on your machine. nexo sends no telemetry.

## Export a session

```
nexo export [SESSION-ID | --last] [--html | --markdown | --json] [-o FILE] [--no-redact]
```

- With no id, the latest session of the current directory is used (else the newest one).
- HTML is the default. It is one self-contained file: inline CSS, no script, no font, nothing loaded
  from the network, light and dark by the reader's `prefers-color-scheme`.
- Messages are markdown rendered to safe HTML. Everything is escaped and raw HTML is shown as text;
  images show their alt text, and only http, https and mailto links stay links.
- Tool calls and results are collapsible `<details>`. An edit shows as a diff. The header gives
  model, date, turns, tokens and cost.
- `-o -` prints to stdout. The default file is `<session id>.html` (`.md`, `.json`) in the current directory.
- In the TUI: `/export html`, `/export json`, `/export notes.html`. The format follows the word or the
  file extension; with no path the file goes next to the session file.

### Redaction

Before anything is written, these become `[redacted]`:

- keys and tokens (`sk-`, `ghp_`, `github_pat_`, `xox`, `AKIA`/`ASIA`, JWTs, `Bearer ...`), PEM key
  blocks, `password=`, `token:` and `API_KEY=` style values, `NAME=value` env lines;
- runs of 40 or more base64 characters that mix digits, upper and lower case;
- the arguments and results of any tool call that names a `.env*` file (as a path or inside a shell command).

`--no-redact` turns it off and prints a warning. In the markdown export the output of such a call is replaced by
`[redacted: .env file]`, and the rest is scrubbed as text. Pattern redaction is greedy but not perfect: read a
file before you share it.

## Keys the model sees

Off by default. With `hide_secrets = true` under `[tools]` in your own `config.toml`, a key, token or password in what a
tool prints, in a file you attach, in the diff of `/commit` and `/review` or in the words of a hook becomes a mask such as
`[hidden:github-…]` before it reaches the model, the screen and the saved session. A project can turn it on, trusted
or not, and cannot turn it off.

It lowers how often a key leaves; it does not promise that none does. A value is known by its format, or by a name beside
it and a random look. **These go through:**

- a value with nothing beside it that says what it is: `printenv DB_PASSWORD`, `jq -r .api_key f`, `cut -d= -f2 .env`,
  a column of a table;
- about one in a hundred random keys of 32 capital and small letters and digits, when nothing but a name such as
  `secret` says what they are;
- a password made of words only, or a short one inside a line of code; some keys of small letters and digits, and more of
  those of letters alone;
- a value without quotes that holds a `$`, a bracket, a backtick or a backslash (`DB_PASSWORD=Kx7$mQ2v`), and a short password
  with a `.` or a `/`;
- a key of no known format whose name mostly means something else: `S3_KEY`, `PROJECT_KEY`, `CACHE_KEY`, `HOST_KEY`;
- a key whose name says that it is public (`NEXT_PUBLIC_…`, `PUBLISHABLE_KEY`, `ANON_KEY`, `SITE_KEY`), unless it has the
  format of a secret one;
- what you type or paste, your answers to a question of the agent, your instruction files (`AGENTS.md`, `NEXO.md`) and
  preferences, pictures and screenshots;
- what a command sends by itself, and what a sub-process reads from the file;
- the files on your disk that keep the full output of a command until the session ends, and sessions saved before.

For a file the model must not read, deny that file in `[permissions]`.

When the model uses a mask:

- An edit that leaves the value in the file it is in runs as any other edit.
- `grep` and `glob` look for the value with no question: they only look at your files. In a `path` a mask is refused; a
  command can carry it.
- Any other call that would put a value back (a command, another file, a page, an MCP server) asks you first and says
  which kind of value goes where. No rule and no hook answers for you. In yolo mode and in `nexo -p`, where nobody is
  asked, the call is refused. So is a command, in every mode, when the value holds a character that a shell reads as
  code (`!`, `#`, `&`, a quote).
- Text that only looks like a mask is written with two colons, `[hidden::…]`.

To see a value, type `!` and its mask; `!` with a command that holds a mask runs with the value, unless a
shell would read a character of it as code. Neither reaches the model.
The values are kept in memory until nexo closes: save a key that its service shows only once.

A saved session keeps its masks. When you go on with it with the setting off, or in a version before 0.3.7, nexo no
longer knows them: a file that the model writes can then hold the mask in place of the key. Leave the setting on for that
session, or start a new one.

An editor may run several sessions in one nexo (ACP): the first that turns it on turns it on for all, until nexo closes.

A password of under 16 characters is hidden beside its name and in what a call that used it prints, not elsewhere.

## The audit log

Off by default. Pass `--audit` to enable it for one run, using the configured path and defaults.
In `config.toml`:

```toml
[audit]
enabled = true
requests = true  # optional; keep model requests and replies, off by default
path = "~/.nexo/audit/nexo.jsonl"   # optional; default ~/.nexo/audit/YYYY-MM.jsonl, one file a month
```

A project's own `config.toml` cannot change `[audit]` unless the project is trusted.

The log is append-only. A background thread writes it, fed by an unbounded queue, so a slow disk never
blocks a turn. One JSON object per line.

Tool call:

```json
{"ts":"2026-11-07T10:00:00Z","kind":"tool","session":"20261107-100000-ab12","cwd":"/work/app",
 "user":"ana","provider":"deepseek","model":"deepseek-chat","tool":"bash","args":"bash cargo test",
 "decision":"allowed","by":"rule","status":"ok","exit_code":0,"duration_ms":1840}
```

- `args` is the tool's one-line summary, redacted, at most 200 characters; `[redacted]` for a call on a `.env*` file.
- `decision` is `allowed`, `denied`, or `asked` (the person was asked and said yes).
  `by` is `rule` (the permission mode and rules), `hook`, or `user`.
- `status` is `ok`, `error` or `denied`. `exit_code` is set for shell commands.

Model request:

```json
{"ts":"...","kind":"request","session":"...","cwd":"...","user":"ana","provider":"deepseek",
 "model":"deepseek-chat","call":"main","tokens_in":1200,"tokens_out":340,"tokens_cached":9000,"cost_usd":0.0021}
```

- `call` is `main`, `sub` (a sub-agent), `reader`, `compact`, `suggest` or `review`.
- `tokens_in` counts input that was not served from the cache (cache writes included); `tokens_cached` is the cache read.
- `cost_usd` uses the prices nexo knows (0 when there are none).

With `requests = true`, main model calls also go to `~/.nexo/audit/requests/<session id>.jsonl`
(or `requests/` next to the configured `path`). Each line has the full request, including system text,
messages and tool specs, the kept reply, and usage. This does not cover sub-agent or other auxiliary
model calls, or calls that fail before a reply stream starts. Requests and replies are pattern-scrubbed,
but redaction is not perfect and the files may contain sensitive conversation data. Review before sharing.

A sub-agent's tool calls are logged like the main agent's (same session, its own `decision` and `by`); `exit_code` is not set for them. Its model requests are `sub`.

## Report

```
nexo audit report [--since 7d] [--by user|model|day] [--json] [--file FILE]
```

Sums tool calls, requests, tokens and cost per user (default), per `provider/model`, or per day, with a
total row. `--since` takes `7d`, `12h`, `30m`, `2w` or a date such as `2026-11-01`. With no `--file` it reads
the configured file, or every month file in `~/.nexo/audit/`. Tool calls count under the model in use.

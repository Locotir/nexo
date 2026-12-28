# Headless contract

`nexo -p` runs without the interface, for scripts and CI. Everything here is stable: scripts may rely on it.

```
nexo -p "fix the failing test" --output-format json --max-turns 20
nexo -p - --effort high < task.md                # the whole prompt from stdin; same as --prompt-file task.md
git diff | nexo -p "review this diff"            # plain stdin is added to the prompt
nexo -p --input-format stream-json --output-format stream-json < messages.jsonl
```

Piped input has 3 s to start when `-p` has a prompt. Input that starts later but before the request goes out is still added to it; input that comes after the request went out is not used, and the run exits 2 and says so on stderr (save the input to a file first, or add `< /dev/null`).

Headless runs are saved as sessions but marked, so they stay out of `/resume`.

## Flags

| Flag | Meaning |
| --- | --- |
| `-p [PROMPT]` | Run without the interface. The prompt may be empty with `--input-format stream-json`. `-p -` takes the prompt from stdin. |
| `--prompt-file FILE` | Read the request from a file (text before any `-p` prompt). Unreadable file: exit 2. |
| `--effort LEVEL` | Reasoning effort for this run: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or a token budget. Over the configuration and `/effort`; a level the model lacks is lowered or raised to the nearest it takes. Nothing is written to the configuration. |
| `--output-format text\|json\|stream-json` | What goes to stdout (below). Default `text`. |
| `--json` | Older flag, kept as it was: every internal agent event as a JSON line (`{"event":"ready",...}`). New scripts should use `--output-format stream-json`. Cannot be combined with `--output-format`. |
| `--input-format text\|stream-json` | `stream-json`: user messages as JSON lines on stdin. |
| `--max-turns N` | Stop after N tool rounds and exit 4 (the model is not asked to go on). |
| `--max-budget-usd USD` | Stop once session spend reaches USD (never raising a stricter configured/managed limit) and exit 6. |
| `--bare` | Reproducible CI mode: skips hooks, MCP servers, local instructions (`AGENTS.md`/`NEXO.md`/`~/.nexo/prompt.md`), start checks, and auto-attached files. |
| `--allowed-tools a,b` | Offer only these tools. An entry with a pattern, such as `bash(git *)`, also allows those calls without asking. An entry that matches no tool is named in a warning on stderr (the run goes on). Alias `--allowedTools`. |
| `--disallowed-tools a,b` | Take these tools away; `bash(rm *)` adds a deny rule. Alias `--disallowedTools`. |
| `--append-system-prompt TEXT` | Added to the end of the system prompt. |
| `--add-dir PATH` | One more folder the file tools may read and write without asking. Repeatable; it also works without `-p`, for the interactive screen; `/add-dir PATH` adds one mid-session. |
| `--json-schema FILE\|JSON` | The final answer must be JSON that validates against the schema. |
| `-i FILE`, `--image FILE` | Attach an image (PNG, JPEG, GIF or WebP) to the first request. Repeatable; it also works without `-p`. |
| `--trajectory PATH` | Also write the run as an [ATIF](#trajectory-atif) trajectory to PATH. `NEXO_ATIF_PATH` does the same when the flag is absent. |
| `--permission-mode`, `--yolo`, `--model`, `--provider`, `--cwd`, `--continue`, `--resume` | As in the interface. `--provider` alone runs that provider's own default model, not the model set for the previous one; `--model provider/model` switches the provider too. |
| `-n TITLE`, `--name TITLE` | Name the session this run writes (or, with `--resume` or `--continue`, rename that one). Empty is refused with exit 2. |

Nobody can be asked in a headless run: a tool call that needs permission is refused (the model sees "Permission denied") unless the mode is `yolo` or an allow rule covers it.

`--output-format`, `--input-format`, `--max-turns`, `--max-budget-usd`, `--bare`, `--allowed-tools`, `--disallowed-tools`, `--append-system-prompt`, `--json-schema`, `--effort`, `--prompt-file` and `--trajectory` are refused (exit 2) without `-p`. A subcommand with `--trajectory` is refused (exit 2) too. `NEXO_ATIF_PATH` is only read with `-p`, where the same refusal applies.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Done. |
| 1 | The run failed or the model hit an error (provider error, a session that cannot be resumed), it only reasoned and never answered, or stdout failed for a reason other than a closed pipe (reported on stderr). |
| 2 | Bad usage: unknown flag or value, unreadable schema or `--add-dir`, no prompt, a line of the input stream that is not a user message, or piped input that came after the request went out without it (it was not used). |
| 3 | The final answer does not match `--json-schema` after one retry. |
| 4 | The turn limit (`--max-turns`, or `agent.max_turns` in the configuration) was reached. |
| 5 | A tool call was refused by the permission policy, a deny rule or `--allowed-tools`, and the run otherwise finished. Text mode prints the first refusal on stderr. |
| 6 | The spend limit (`--max-budget-usd`, `agent.max_cost`, or `agent.max_cost_day`) was reached. |
| 130 | Interrupted (Ctrl-C or a closed stdout pipe, which stops the run without another result). A second Ctrl-C leaves at once; `json` and `stream-json` still end with their result. |

Before this contract a turn that did not finish exited 2; it now exits with the specific code above. With several messages on the input stream, the exit code is the first non-zero one.

## text (default)

The reply streams to stdout. Tool calls and notices go to stderr.

```
$ nexo -p "say hi"
Hi.
```

With `--json-schema` the validated answer is printed once, as compact JSON.

## json

One object at the end, on one line:

```json
{"type":"result","subtype":"success","is_error":false,"exit_code":0,"result":"Hi.","session_id":"20261107-101500-ab12","model":"claude-x","num_turns":1,"usage":{"input_tokens":812,"output_tokens":4,"cache_read_tokens":0,"cache_write_tokens":0},"cost_usd":0.0031,"duration_ms":1840,"stop_reason":"end_turn"}
```

- With an input stream the object is the one of the last message, with the `exit_code`, `subtype` and `error` of the run.
- `subtype`: `success`, `error` (exit 1 or 2), `error_schema` (3), `error_max_turns` (4), `error_permission_denied` (5), `error_max_budget` (6), `interrupted` (130).
- `stop_reason`: `end_turn`, `max_turns`, `max_budget`, `interrupted` or `error`.
- `num_turns`: model calls made. `usage` and `cost_usd` are the session totals.
- `structured_output`: the parsed answer, when `--json-schema` is given and it validated.
- `error`: the reason, when `is_error` is true and a reason is known. For exit 5 it is the first refusal, naming the call and the allow rule or mode that would permit it.
- `plan_usage`: when the request ran on a subscription login and the backend reported the plan, an array of `{"plan": "codex", "tier": "plus", "meters": [{"label": "wk", "used_percent": 1.0, "resets_in_seconds": 569444}]}` (`used` and `limit` too for a plan that counts requests). Absent for a provider on a key. See [PLAN-USAGE.md](PLAN-USAGE.md).
- With `--output-format json` or `stream-json`, headless setup prints one result with `exit_code` 2 for prompt, schema, image, budget or `--add-dir` validation errors and `--max-turns 0`. The argument parser leaves stdout empty for unknown flags, missing values and invalid values such as `--max-turns abc`.
- A run that cannot start (no provider, an unknown provider or a configuration that does not parse) prints the same object with `subtype` `error`, `exit_code` 1, empty `result`, `error` set and no session, on stdout with `json` and `stream-json` (with `--json`: one `{"event":"error","message":...}` line). The one-line message goes to stderr too, and the exit code is 1.

## stream-json

One JSON object per line, as it happens. Every line has a `type`:

```
{"type":"init","session_id":"...","provider":"mock","model":"mock","tools":["read","bash"],"cwd":"/work","permission_mode":"ask"}
{"type":"assistant_delta","text":"Reading"}
{"type":"assistant","text":"Reading the file."}
{"type":"tool_use","id":"c1","name":"read","input":{"path":"a.txt"},"summary":"read a.txt"}
{"type":"tool_result","id":"c1","is_error":false,"content":"hello file","elapsed_ms":3}
{"type":"notice","level":"warn","text":"..."}
{"type":"result","subtype":"success","is_error":false,"exit_code":0,"result":"Done.", ...}
```

`init` comes first. `assistant_delta` carries streamed text, `assistant` the whole message once it is complete. `result` is the last line and has the fields of the `json` format. With an input stream there is one `result` per user message.

## Input stream

With `--input-format stream-json`, each stdin line is a user message. Accepted shapes:

```
{"type":"user","message":{"role":"user","content":"first question"}}
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"second"}]}}
{"content":"also fine"}
```

Blank lines are skipped, and lines whose `type` is not `user` are ignored. Messages run one after another in one session, each waiting for the previous answer. The run ends when stdin closes. If `-p` has text, it is the first message. `--json-schema` cannot be combined with an input stream (exit 2).

## Background jobs

A request does not end while a background job (`bash` with `background: true`, or a sub-agent) is still running: the end of a job gives the model its result in a follow-up turn, and that reply is the answer. While it waits, stderr says `nexo: waiting for N background job(s) to end (job 3 shell: ...) · no time limit · Ctrl+C ends the run and kills them`. There is no time limit: a job that never ends (`tail -f`) keeps `nexo -p` running until the job ends or the run gets Ctrl+C or SIGTERM. The job review (`job_review`) can stop a job only for what it printed since the last look (it waits for input, repeats the same lines or fails over and over), never for its silence: a job that hangs without printing, from the start or later, is waited for without end. A script that must not wait forever runs `nexo -p` under `timeout`.

- A server is not waited for without end when nexo knows it (`python3 -m http.server`, `vite`, `next dev`, `uvicorn`, `flask run`, `rails server`, `php -S`, `nginx` and the like), it listens on a TCP port, nothing else runs in its job, and it has printed nothing for 10 minutes (`NEXO_SERVER_QUIET_SECS` sets another time; with 0 every job is waited for). It is stopped with the run and named like any other job. With `--permission-mode yolo` the line adds that `detach: true` keeps a server running; in the other modes `bash` asks each time for that, and a run with `-p` can only refuse. Every other job is waited for, also one that opens a port, as it may end with a result: a test, a script that starts a server, a server of your own (`node server.js`). On Windows every job is waited for.
- One Ctrl+C or SIGTERM during the wait ends the run with exit 130 and kills the jobs.
- With an input stream, the next message ends the wait for the previous request (its result goes out, the jobs keep running) and runs at once. Later requests do not wait for those jobs: the reply to the end of one is a result of its own. When stdin closes during a wait, or while such a job still runs, the run goes on waiting.
- A run that ends with jobs still running names them. `json`: `killed_jobs` (`[{"id":3,"kind":"shell","label":"sleep 60"}]`, the whole label) and, when there is no other error, `error` (`killed: nexo -p ended · job 3 (shell) sleep 60`, each label cut to one line); text mode prints that line on stderr. With `stream-json` output a result line is final once printed: when the last one went out before the input closed, its jobs are named on stderr only.

## Schema

`--json-schema` takes a file path or inline JSON (anything starting with `{`). The model is asked to answer with only JSON matching the schema. If the answer does not validate, it is sent back once, in the same session, with the errors. A second miss exits 3. The checker covers `type`, `enum`, `const`, `properties`, `required`, `additionalProperties`, `items`, `minItems`, `maxItems`, `minLength`, `maxLength`, `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `anyOf`, `oneOf`, `allOf`, `not` and local `$ref`; other keywords (such as `pattern` and `format`) are ignored.

## Trajectory (ATIF)

`--trajectory PATH` (or `NEXO_ATIF_PATH=PATH`) writes the run as an [ATIF](https://github.com/harbor-framework/harbor/blob/main/rfcs/0001-trajectory-format.md) v1.7 trajectory, the JSON format Harbor and the Harness Leaderboard read. Other output is unchanged.

- Step 1 is the request. Each later message the run sends (an input-stream line, the schema retry) is a `user` step too.
- Each model reply is one `agent` step: its text, its reasoning when the provider returns it, and its tool calls with their ids and arguments.
- The results of those calls go in the same step's `observation`. A result over 256 KiB is cut, and `extra.truncated_bytes` says how much was left out. A call that a turn or spend limit kept from running gets the result `not run: <reason>` and `extra.not_run`; one left without a result by Ctrl+C or an error gets `no result was saved: <reason>; the call may have run`.
- `metrics` on agent steps: `prompt_tokens` counts all input tokens, cached ones included; `cached_tokens` is the cache read; `cost_usd` is what that step's model calls cost. Reasoning tokens are in `metrics.extra.reasoning_tokens`.
- `final_metrics` totals this run, excluding any spending replayed from a resumed session. Its `extra` has the result's `subtype`, `stop_reason` and `exit_code`.
- A context compaction is a `system` step with `extra.context_management.type = "compaction"`.
- The file is replaced atomically at checkpoints and on exit, including a refusal, a limit or Ctrl-C. Short runs checkpoint each step; longer runs checkpoint after about another quarter as many steps. A hard kill can lose work since the last checkpoint. On a startup failure or refusal after argument parsing (a mistyped command, a subcommand, a bad flag value), a single `system` step records that there was no request.

Paths are relative to the directory you started nexo in. Use a separate file for each run. **Treat it as sensitive:** it can contain prompts, model reasoning, commands and file contents. A write error goes to stderr and does not change the run's exit code.

Known gap: sub-agents (the `task` tool) are not embedded; their step has only the tool's own result. For leaderboard runs, take the tool away with `--disallowed-tools task`.

## Network switches

`NEXO_NO_UPDATE_CHECK=1` disables the update check. `NEXO_NO_CATALOGUE_FETCH=1` disables models.dev catalogue fetches, including explicit `nexo models --refresh`; cached and bundled data remain available. These switches do not disable provider model-list requests or other network activity; configure those separately.

## TLS roots

nexo trusts the system CA store first (`SSL_CERT_FILE` and `SSL_CERT_DIR` are honoured); when it is empty or unreadable, as in a container image without `ca-certificates`, it falls back to the bundled Mozilla roots.

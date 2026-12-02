# Work mode

Work mode coordinates a multi-part job as a graph of nodes in the project store. The model proposes a plan with the
`work` tool, launches parallel workers on ready nodes, and checks each result with evidence before a node counts as
done. The board and its ledger stay on disk, so a run survives a restart.

## The `work` tool

The `work` tool is available only to the coordinator session; sub-agent workers never receive it. It supports seven
actions:

- `propose`: validates a plan of nodes (with `id`, `title`, `spec`, optional `check`, `kind`, `depends_on`,
  `parent_id`, `agent`, and `model`), constraints, and budget. In interactive permission modes it shows the plan as
  markdown and asks you to choose **Start work**, **Edit plan**, or **Cancel**. In `auto` (`yolo`) mode it starts
  without asking. In `read-only` mode the plan is returned as text and does not start.
- `replan`: adds, updates, or removes nodes with a one-line `reason`.
- `verify`: settles a node in `review` as `done` (`ok: true`) or returns it for another attempt (`ok: false`),
  recording evidence (`command`, `test`, `file`, `url`, `diff`, or `note`).
- `skip`: marks a node `skipped` with a `reason`.
- `ask`: marks a node `waiting` on a question for you.
- `status`: returns a short digest of the mounted board (the only action allowed in `read-only` mode).
- `close`: closes the run with a final `summary` listing each node as verified, failed, or skipped.

Once a run starts, the coordinator launches ready nodes with `task` (passing `node_id`). Nodes move through `todo`,
`working`, `review`, `waiting`, `blocked`, `done`, `failed`, and `skipped`. Each worker holds a fenced lease
(90 seconds without a heartbeat); expired leases are reaped automatically so abandoned nodes return to `todo`.

## The `lead` sub-agent

The `lead` profile (`task` with kind `lead`) coordinates one part of a large job: it splits the objective among up to
4 parallel workers, verifies each worker's report with commands of its own, retries a failed part at most once, and
returns a short summary (`verified` / `failed` / `unverified` with evidence and `path:line`).

Only `lead` gets `task` and `jobs` among sub-agents: workers cannot delegate, and a `lead` cannot start another
`lead`.

## TUI commands

- `/work <objective>` asks the model to plan the objective with the `work` tool (a proposal you approve) and sets it as the goal.
- `/work resume|pause|stop [slug]` changes the state of a run. Without a slug it uses the only live or resumable run the TUI knows of; with several it asks which.
- `/work` alone opens the graph view of the runs.
- While a run is live or resumable, the status line shows a chip `work <title> done/total`. It is cut to fit the width.

## Configuration

```toml
[work]
coordinator_model = "provider/model"  # optional; default: the session's model
auto_start = false                    # default: false
max_workers = 4                       # workers at once, at least 1
max_attempts = 2                      # tries per node before it fails, at least 1
max_cost = 5.0                        # dollars per run; default: no limit
```

`max_workers`, `max_attempts`, and `max_cost` supply the default budget whenever a `work` proposal leaves them out.

## Limits

- Up to 40 nodes per plan and nesting depth up to 3.
- At most `max_workers` workers run at once (clamped to 1..=8); remaining ready nodes wait.
- A node gets `max_attempts` tries (clamped to 1..=3) before it is marked `failed`.
- When `max_cost` is reached, the run stops claiming new nodes until the budget is raised.
- Only the worker holding a node's active lease token can heartbeat or settle that node.

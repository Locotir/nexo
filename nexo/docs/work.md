# Work mode

Work mode is nexo's native way to run a large job as a plan. You state the goal; a coordinator splits it into a
graph of nodes, workers carry the nodes out in parallel, and each result is checked before the node counts as done.
The plan, its state and the evidence are kept on disk, so a run survives a restart and can be resumed.

## Starting

- `/work <objective>` plans the objective now.
- `/work` alone opens the view of the active run, or a picker of runs (live, paused, finished) when none is active.
- `/work resume [slug]`, `/work pause` and `/work stop` control a run.
- The suggestion chip: when a message looks like a multi-part job, a one-line chip appears above the draft
  (`Run it as work?`). `w` accepts, `esc` dismisses, and "never" lowers the score for that kind of sentence. The
  check runs in the interface and costs no tokens. Clicking the chip is the same as `w`.
- The model may also propose a plan itself with the `work` tool.

Every plan is shown first as a drawn graph with its constraints, an estimated cost range and the budget. You choose
Start, Edit (your note goes back to the coordinator, which proposes again) or Cancel. Only with
`[work] auto_start = true` in Auto permission mode does a plan start without asking. In read-only mode a plan is
drawn but not run.

## The live view

A full-screen layered graph of the nodes, with the workers that run them and a timeline of what happened. A node is
`todo`, `working`, `review`, `waiting` (needs you), `blocked`, `done`, `failed` or `skipped`. A worker that reports
a node done moves it to `review`; the coordinator verifies with evidence (a command and its exit code, for example)
before it becomes `done`. A failed check sends the node back until `max_attempts` is used up. Below 80x24 the graph
becomes a list of the open nodes. With animations off nothing moves; the view stays idle when no node is active.

## Keys

Every key is also a clickable chip in the footer.

| Key | Action |
|---|---|
| arrows, click | select a node |
| `enter`, double-click | node detail |
| `o` | open the worker's transcript |
| `a` | answer a node that waits on you |
| `f` | follow the newest working node |
| `p` | pause: no new claims, running workers finish their node |
| `x` | stop the run (resumable; partial reports are kept) |
| wheel, drag | scroll the graph or timeline, pan a large graph |
| `esc` | close the view |

## The lead sub-agent

The `lead` profile is a coordinator for one part of a large job: it splits it among up to 4 workers, reads their
reports and answers with what was verified. Only a lead can start workers; a worker cannot delegate and a lead
cannot start another lead. Work mode uses leads for sub-trees (groups of nodes).


## Configuration

```toml
[work]
coordinator_model = "provider/model"  # default: the session's model
auto_start = false                    # start a plan without asking (Auto mode only)
max_workers = 4                       # workers at once, at least 1
max_attempts = 2                      # tries per node before it fails, at least 1
max_cost = 5.0                        # dollars per run; default: no limit
```

## Limits

- At most `max_workers` workers run at once; the rest of the ready nodes wait.
- A node gets `max_attempts` tries, then it is marked `failed` and the coordinator replans or asks you.
- When `max_cost` is reached the run pauses and says so; nothing new starts until you raise it or resume.
- One run is live per session; a second session opens the same run read-only.

# How RACE builds the view of a call

Checked against the code of `main` after the masking rename (2026-12-01). The running engine is the one in
`nexo/crates/nexo-race/src/masking/` (`MaskingEngine`), driven by `BuiltIn` in
`nexo/crates/nexo-agent/src/context.rs` and the turn loop in `nexo/crates/nexo-agent/src/turn/start/`.
Constants are quoted with the file that holds them. Diagrams show the mechanism; their numbers are illustrative.

## Principles

1. **RACE is never switched off.** `auto`, the default, is RACE. A setting it cannot run is left out and the
   rest still applies (`BuiltIn::lenient`), with one line in the transcript. `plain` and `compact` exist as
   choices for comparison; nothing picks them for you.
2. **The history is never edited and nothing is rewritten by a model.** What the model sees is a view chosen by
   rules over the history. What leaves the view stays on disk under a name (`m00042`) and `recall` brings it back.
3. **The first message is never touched.** Neither is the person's prose, nor the agent's, below the emergency
   ceiling. Only the bodies of tool results are replaced. Oversized noisy `bash`/`grep`/`glob`/`web_fetch` outputs
   (`> 18,000` chars) are bounded once at intake (head + error/test middle lines + tail, archiving raw text atomically
   with a `ref:sha256:` pointer) so they enter history already clean with zero cache invalidation.
4. **The cache prefix is stable.** Between cuts nothing before the end of the view changes. What is rebuilt for
   each call (the tail) goes at the end of the last message. When no facts, failures, associative matches, or
   masked evidence exist, Zone 3 stays completely silent (0 tokens).
5. **Not forgetting ranks above cost** when a failure or a rule the person gave is at stake: the person's rules
   outlive tool facts in the ledger, and Zone 0 (`PinnedLedger`) anchors negative constraints and repeated dead ends
   verbatim across explicit LLM compactions.

## What runs by default

A normal session builds `Race::new("")`. An empty spec, or one with only the keys listed under "Settings",
runs the masking engine. The previous engine (epochs, `target`, `cap`, topic cards, nudge) runs only when the
spec asks for it (below).

## One model call, in order

1. **The host sets the window.** `view_window` (`turn/start/view.rs`) gives the engine
   `room x 0.95 / ratio` estimated tokens once the provider's token count has been compared with the estimate
   (`ratio`), and `room x 17/20` before any count. `room` is the model's window less the reply. After a
   request the provider refused as too long with no number, the ceiling is three quarters of that request
   (`refused_cap`). The host also gives the cache prices, the cache usage and the calls left
   (`set_ratio`, `set_write_and_tier`, `set_left`).
   The engine plans in its own estimate; the host then measures the request it built as it goes out
   (`window_fit`, `crate::meter`: the provider's counts where they reach, calibrated BPE beyond them). A view that
   still passes the window is planned again by the ratio measured on it, smaller each try, before any refusal.
   Where the count is in doubt at the window's edge, the provider's count endpoint is asked first, where it has one.
2. **New messages are indexed once** (`sync_with_prefix`, `ingest_message`): file reads and writes, failures,
   facts of the ledger, the size of every message. Shell output over 400 bytes is squeezed at birth
   (`birth_squeeze`, below), so the squeezed form is what the first call already sends.
3. **The planner decides whether to cut** (`MaskPlanner::plan_epoch`, `masking/planner/`):
   - A cut is *forced* when the view is over the budget the host gave, or the total (system prompt plus view)
     passes `ceiling_frac` of the window (0.85), or passes the long-context price cliff of the provider
     (`long_above`, when the provider has one).
   - A forced cut lands at `FORCED_LAND_FRAC = 0.70` of the effective ceiling (`masking/planner/mod.rs`), so about 30 %
     of runway is left before the next cut. Within tiers 2 and 3 it orders message batches by reuse risk per
     saved token, and below the landing target it only sweeps extra tier-2 results that sit behind the prefix
     break already being paid and pass their marginal risk test.
   - A cut after a pause longer than the cache TTL (`cache_ttl`, wired by the host per provider — 300 s or 3600 s
     for Anthropic, 1800 s for OpenAI/Codex and Copilot non-Messages routes, 300 s for Gemini/others — or set via
     `Race::cache_ttl`) is a *cold* cut: the provider is rewriting the prefix anyway (`C_rewrite = 0`), so RACE
     sweeps every tier 0–2 result (including stale reads) whose write plus rent savings outweigh its recall risk,
     counted in `cold_epochs`.
   - A warm cut that is not forced is *voluntary*. It is looked at only right before a model call (the history
     ends in a user message), only after 4,000 tokens of growth since the last landing, and only above
     `voluntary_floor` (48,000 tokens by default, unless closed-subtopic outputs are ready to discharge). First, each
     tier 0–2 candidate must pass its own marginal profitability check (warm already-cached outputs save rent
     `(1 + h) r s`; cold or unsent outputs save write plus rent `(w + h r) s`) against its age- and tool-kind-
     weighted reuse risk. Then the planner scans suffix cut points `cut_from` from newest to oldest, charging
     `C_rewrite = effective_rewrite_pen x (resent_old + stub_tokens)` only for previously cached messages (never
     unsent tail messages), using a synthetic rewrite guard `flat_phi_guard = 1.5` when `billing = "tokens"`
     (`r >= 0.99`) so flat-rate plans batch cleanly without per-turn TTFT thrashing, an adaptive survival horizon `h`
     (growing with elapsed calls, capped by `calls_left` when known), tool-kind cascade risk (protecting active
     source reads against re-read cascades), and a Wilson order quantity `sqrt(2 g_m C_rewrite / r)`. It picks the
     suffix maximizing net savings. A refused cut is counted in `epochs_refused`.
   - `mode=mask` never makes a voluntary or cold cut: it cuts only when forced.
   - **Re-read circuit breaker:** if the model re-reads or recalls a file whose earlier read was masked, RACE
     permanently pins that normalized file path for the rest of the session (`circuit_breaker_pins`) so it is never
     voluntarily masked again.
   - **Proactive cliff margin:** when defending a provider `LongTier` cliff (`long_above`), forced cuts land with
     a 10 % safety margin (`0.90 x tier_cliff`).
4. **What can be masked.** Tool results only, never the last message, never the first. In order of priority
   (tier): 0 reads made out of date by a later whole-file write or re-read of the same file, and reads a later
   partial edit changed; 1 outputs identical to a later one; 2 older outputs; 3 (only when forced) recent
   outputs, unresolved active-turn failures, the latest read of a recently edited file, and recalled outputs
   whose held turns are over. A read changed by a partial edit never starts a warm voluntary cut: it goes in a
   forced cut, a cold cut, or with a voluntary cut made for other reasons when it sits at or after `cut_from`.
   A result is *recent* for `protect_turns` (5) turns and the last `max(3 x protect_turns, 4)` results, or
   while part of the current turn's undigested reading burst (up to `UNDIGESTED_CAP = 16,000` tokens before
   the assistant writes prose or calls `note`). A result smaller than `MIN_MASK_SAVING = 48` tokens over its
   stub is left. Both a recalled result and its target stay whole for `protect_turns` turns; after that they
   go only in a forced cut, never as the reason for a voluntary one.
5. **Emergency eviction.** If masking every eligible result still leaves the view over the budget or the
   ceiling, whole old messages leave, down to 0.85 of the cap, always on an assistant boundary so no tool
   call loses its result, and always keeping the person's latest request.
6. **The view is built.** Masked results become stubs, squeezed outputs their squeezed text, then the tail is
   added at the end of the last user message if it fits the budget. A tail that does not fit is dropped and
   counted in `tail_dropped`.

```mermaid
sequenceDiagram
    participant Host as agent loop
    participant R as RACE (masking engine)
    participant LLM as Provider

    Host->>R: window, budget, prices, calls left, history
    R->>R: index only the new messages, squeeze shell output
    R->>R: forced cut? voluntary cut that pays?
    alt cut
        R->>R: stub old results (tiers 0 to 2, then 3 if forced), evict if still over
    else no cut
        R->>R: append only
    end
    R->>R: tail: ledger, failures, historical evidence
    R-->>Host: view, tokens, stats
    Host->>LLM: request
```

## What the model sees

A masked result keeps its place in the conversation and its tool call. Its body becomes one line:

```text
[curator] m24355 (read src/lib.rs, ~3100t, older tool output; recall m24355)
```

`m24355` is the 1-based position of the message in the history in five digits at least (`m00042`);
`~3100t` is its size; the reason is one of `superseded by edit in mNNNNN`, `file changed by the edit in mNNNNN`,
`re-read in mNNNNN`,
`identical output appears later` or `older tool output`. The `recall` part appears only when the `recall` tool
is registered for the session (`recall=1`, the default).

A failed shell output also keeps its exit code and its first error line (up to 100 characters), so the model
can tell what failed without recalling it:

```text
[curator] m24863 (bash, exit 101, ~688t, older tool output: "error[E0433]: failed to resolve: ..."; recall m24863)
```

Every stub also carries a small preview of the output: its line count and its first and last non-empty line,
each cut to 80 characters (quotes turned into `'`, runs of spaces into one), plus deterministic symbolic middle
facts (`SymbolicFacts`: declarations, `key=num`, multi-digit numbers/decimals, hex offsets, error codes, and file
paths, up to 240 chars) on non-stale (`Old`/`Forced`/`Cold`) stubs so the model can retain exact numeric/identifier
facts without recalling (stale/superseded stubs omit symbolic facts to avoid leaking outdated values):

```text
[curator] m24870 (bash, ~3200t, older tool output; 214 lines, first "running 212 tests", last "test result: ok. 212 passed"; recall m24870)
```

An output with one non-empty line shows it once (`; 1 line: "..."`); an empty one shows no preview.

The stub is built once, when the output is indexed, and never changes afterwards, so it does not break the
cached prefix.

The `recall` tool takes the name as `m42`, `m00042`, `42` or `#42`; they all mean the 42nd message, and the
engine reads the same way when it marks a message as recalled (`parse_recall_target`). The message comes back
as it was, whole, when it is up to 16 000 characters (`DIGEST_ABOVE`, `recall.rs`). A longer one asked for
without `from`, `to` or `skip` comes back as its first 8 000 and last 4 000 characters (whole lines) with the
range left out and the `from`/`to` that brings it, so the model reads the middle only if it needs it. In the
measured sessions 395 of 1136 recalls without a range returned at least 90 % of the original; the 12k-character
ones were glances at a figure, and the 40k-60k ones were followed by ranges anyway. Asking with `from`, `to` or
`skip` always gets exactly that.

Outputs of one tool-results message are masked as one batch: if any output of the message is held back (recent,
recalled, a young failure, an active file), its older-tier siblings are held too, and a forced cut does not stop
in the middle of a message. Superseded and duplicate outputs still go on their own.

## What the call carries beyond the view

Built again for each call, never part of the cached prefix, and at most `evidence_tokens = 1200` tokens in all
(less if the budget leaves less). It is added only in `mode=auto`, only if more than 40 tokens are available.

| Section | Share of the tail | Content |
|---|---|---|
| Ledger / Zone 0 Pinned | 30 % | Active constraints, bi-temporal overrides, conflicts (`EntityStateLedger`), and carried Zone 0 rules/dead ends (`PinnedLedger`) |
| Failures & loop guard | 20 % | Unresolved failures of the current turn and `>= 3` consecutive no-progress repetition warnings (`FailureGuard`) |
| Associative memory | up to 280 t | Sealed earlier subtopics recalled by 3-step bipartite spreading activation (`AssocGraph`) only when all four silence gates fire |
| Historical evidence | the rest | Quoted lines from earlier, now masked or evicted, that the request or a failure names (`TurnEvidence`, 2-step turn expiry) |

**Associative memory & Task Frame Stack.** `TaskFrameStack` detects subtopic transitions (explicit switches,
suspend/resume, and topic-overlap boundaries) and seals completed chapters atomically into `AssocGraph`
(`nexo-race/src/assoc_graph.rs`) as compact EAV episodic cards with SHA-256 provenance and bi-temporal `supersedes`
edges. On subsequent user turns, 3-step spreading activation (`d = 0.78`, `beta = 0.60`, bilingual EN/ES lemmas and
paraphrase bridges, ACT-R base-level recency) surfaces up to 3 relevant closed cards in Zone 3 only when all four
silence gates pass (Novelty, Multi-Cue Convergence, Specificity `IDF >= 0.85`, Relative Margin `>= 55%`).

**Offline predictive evaluation (`RACE-ColdBench v3`).** `cargo run --release -p nexo-race --features sim --example coldbench`
runs the deterministic 3-layer evaluation suite (6 work archetypes, 4 pricing/TTFT regimes, exact LCP cache +
behavioral residual + convex distractor rot, 8-dimension Pareto gate, frozen Layer 2 counterfactual probe export,
and Layer 3 `nexo-bench` causal segregation & `pass^k`).

**Ledger.** It holds versioned facts (a path, a port, a decision, a correction) with the authority of their
source: the person outranks tools, which outrank the agent. A later fact on the same subject supersedes the
earlier one and shows the conflict. It keeps at most `MAX_LEDGER_ENTRIES = 160` entries; when it is trimmed,
the person's live entries (up to `MAX_PINNED_RULES = 160`) go last, so a rule the person gave is not lost to
tool facts. After a compaction, the person's rules are carried and shown on the summary message.

**Failures** (`FailureGuard`): a run is a failure if the tool said so, or a shell or write output in its first
8 KiB shows a non-zero exit, `FAILED`, `panicked at`, a Python traceback or `error[E...]`. At most
`MAX_FAILURES = 12` are kept, and only those of the current turn are shown. A failing run also triggers a
search of the history for related earlier lines in the same round.

**Evidence** keeps what it found for every tool round of the turn (not only the first). Prose quoted is at
most `PROSE_TOKENS = 400` tokens; at most `MAX_PINNED_POSTS = 32` lines stay pinned.

**Birth squeeze.** A successful shell output over 400 bytes is rewritten without loss (repeated lines and
noise folded) if that saves at least 64 tokens. The saving is counted in the stat `birth_saved`.

## State of files

`FileVersionTable` follows every read and write of a path. A read is superseded when a later whole-file
write or full read of the same path exists, and stale when only a later partial edit changed it (`status_of`,
`ReadStatus::StaleByEdit`). The latest read of a file
that was written is "active": it is held below the ceiling, with a re-read prior of `reread_prior x 2.5`
(at most 0.25). Partial reads are not taken as the whole file.

## The previous engine

It is `Engine` in `nexo-race/src/engine.rs`, with its own spec (`D_SPEC` in `params.rs`: `target`, `cap`,
`hard`, `eoq`, `epoch`, `cards`, `nudge`, `ledger`, `notes`, `pin`, `rules` and so on). It is used when
`uses_legacy_spec` is true: the spec has `engine=legacy`, `legacy=1` or `v1=1`, or any key of `D_SPEC` other
than `recall`, `directives` and `ratio`. Examples: a `[context] working_set = "20000/40000/80000"` sets
`target`, `cap` and `hard`, so it switches to the previous engine, and the transcript logs one line when it
does (`policies.rs`). The window-fit view of the host (`window_fit/curator.rs`, `FIT_SPEC = "recall=0"`) uses the
turn's own engine. Nothing in a default session sets these keys.

## Settings

`[context] curator_spec` is a `key=value;key=value` string. These keys run the masking engine
(`Config::parse`, `masking/config.rs`); an unknown key is an error and `BuiltIn::lenient` then leaves it out.

| Key | Default | Range | Meaning |
|---|---|---|---|
| `mode` | `auto` | `auto`, `mask`, `off` | `auto` is the full engine; `mask` cuts only when forced and adds no tail; `off` sends the history as it is |
| `birth_squeeze` | `1` | 0/1 | squeeze shell output at birth |
| `rewrite_margin` | 1.15 | 0.1 to 20 | factor on the cost of a voluntary cut |
| `horizon_steps` | 12 | 1 to 200 | calls ahead a saving counts for |
| `ceiling_frac` | 0.85 | 0.50 to 0.98 | share of the window that forces a cut |
| `protect_turns` | 5 | 0 to 50 | recent turns whose results are not cut unless forced |
| `evidence_tokens` | 1200 | 0 to 16000 | size of the tail |
| `reread_prior` | 0.04 | 0 to 1 | chance an older output is read again |
| `voluntary_floor` | 48000 | 0 to 500000 | minimum total tokens before warm voluntary cuts run |
| `flat_phi_guard` | 1.5 | 0.0 to 10.0 | synthetic rewrite guard multiplier when `billing = "tokens"` (`r >= 0.99`) |
| `recall` | `1` | 0/1 | offer the `recall` tool |
| `directives` | `0` | 0/1 | inject curator system directives |
| `ratio` | host's | 0 to 1 | cache read price over input price, for tests |

The host's ratio comes from the model's prices: cache read over input. A cache price of 0 next to an input
price is one the catalogue left out, so it counts as unknown and the default 0.1 applies, as with no prices;
weighed as a free cache, no cut would ever pay. A provider set to `billing = "tokens"` (a plan that counts
every token alike) is given a ratio of 1: the cache saves nothing, so cutting is never a rewrite cost.
Replayed over the 29 public fixtures, that sends 49 % fewer tokens than no curation, against 38 % at the
default ratio.

`masking=1`, `masking=auto|mask|off` and `engine=masking` select the engine explicitly (`engine=default` and `engine=race` are accepted too).

## On-demand trimming (`/cut` and `/compact`)

With RACE masking on, both commands trim the view once. They leave the history on disk
and the window size alone. No model runs. Use `recall` to read hidden messages.
The next request rewrites the changed part of the prompt cache.

- Use `/cut` before changing topics. It keeps the first message, ledger rules and facts,
  the last request and its answer. Earlier turns are hidden even if the ledger misses
  explicit rules. The notice counts affected requests. The model sees their latest
  eight `recall` IDs, newest first, and a count of the rest. Tool outputs may be masked.
- `/compact` keeps the contiguous turns on the current topic, current reads of active
  topic files, recent outputs from this turn, unresolved failures and ledger rules.
  It masks stale or superseded outputs first, then duplicates, off-topic outputs
  and older outputs. It hides earlier off-topic turns.
- With either command, `50k` aims for 50,000 tokens left and `-80k` aims to free 80,000.
  `/cut` with a number stops there: it can leave older turns in view, and it does not count hidden rules.
  With a target, `/compact` can also mask the remaining outputs. It hides older turns
  only if masking is insufficient. Protected messages can prevent reaching the target.

Without RACE masking, `/cut` does nothing. With `plain` or `compact`, `/compact` asks the
model for a summary. `/compact summary` requests a summary even with RACE.

## Margins that stack

Three margins apply to the window, one over the other: the host keeps the view at 0.95 of the window divided
by `ratio` (`view_window`); the engine forces a cut at 0.85 of that (`ceiling_frac`); and a forced cut lands
at 0.70 of that ceiling (`FORCED_LAND_FRAC`). So a forced cut lands at about 0.60 of the host's window, and
the largest view without a cut is about 0.85 of it. An offline replay A/B (five sessions,
real windows) of a single owner of the margin, with the ceiling at 0.98 of the window, gave no fewer forgotten
words and 2.8 % more cost, so the margins stay; that replay leaves out the host margin.

## Stats

The engine records, per session: `epochs` (cuts made), `epochs_refused` (voluntary cuts the cost rule
refused), `masked` (results stubbed), `evicted` (messages evicted), `miss` (tokens of cache predicted lost by
the cuts) and `miss_page`, `birth_saved` (tokens saved by the squeeze) and `tail_dropped` (tails that did not
fit). Per tool kind (`read`, `write`, `exec`, `search`, `other`) it counts `masked_<kind>` (outputs masked) and
`recalled_<kind>` (masked outputs the model recalled), and `reread_masked` counts files read again after their
read was masked. The host adds the real cache misses it saw.
The TUI shows the masked and recalled counts per kind and the re-reads in `/context` while the policy is `curator`.

The session record (`~/.nexo/sessions/*.jsonl`) also keeps one `{"type":"race",...}` line per mask and per recall, so
window and A/B runs need no guesses. A `mask` line has `msg` (0-based index of the message, `m00042` is 41), `tool`
(the kind), `orig` and `stub` (tokens before and after) and `round` (views built by the curator so far; it restarts
when the curator is rebuilt). A `recall` line has `msg`, `at` (the message that holds the answer), `tool`, `round`,
`tokens` (the answer), `from` and `to` when a line range was asked, and `since` (rounds since the mask). The lines
are written after the view is built, never enter a request and change no byte of it; readers that do not know the
type skip them. Read them with `cargo run -p nexo-bench --example race_events -- FILE...` (per file and total:
masks, recalls, tokens saved, recalls per 1k tokens masked, mean rounds to a recall).

## Where rules are saved

The `note` tool takes a `scope`. With `session` (the default) a `Rule:` line lives for the session. With
`global` it is also saved to `~/.nexo/prompt.md`, and with `project` to the project's instructions file, or
`AGENTS.md` at the project root when there is none, dated, under `## Remembered by nexo`
(`nexo-tools/src/note.rs`, `nexo_core::compat::rules_file`). These files are read into the prompt of later
sessions; the ledger is what holds a rule within one.

## What is not confirmed here

- Whether a long real session ever reaches the provider-rejects fallback (`compact` after a refusal): not
  measured.
- The stacked margins above were compared only in the offline replay, without the host margin; live runs
  are not measured.
- The previous engine's documentation is no longer kept here; read `params.rs` and `engine.rs`.
- Figures are in [`results.md`](results.md), with dates and commits.

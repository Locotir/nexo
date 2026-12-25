# Changelog

CI builds a release on every push to `main` and names it `build-<commit>` (the last five are kept);
a `vX.Y.Z` tag builds a versioned release. `nexo --version` prints the same commit. The version in
`nexo/Cargo.toml` is raised before its tag. Dates are commit dates; newest first.

## Unreleased

### Added
- Dictation: `/voice` or `F5` records the microphone and puts the words in the draft, never sent by itself. A recorder of the system and `whisper-cli` (or `[voice] command`) do the work on this computer; `[voice] model` names the speech model. A missing tool or model is said in one message; nothing is downloaded. The clock of an open microphone stays in sight on the smallest screens.
- Sub-agent session lanes (`nexo-agent/src/session/lane.rs`), on by default: each sub-agent run keeps its conversation in `<session>.agents/aN.jsonl` beside the session (a header with `seq_ceiling`, the messages byte for byte, `lane_closed`; a torn tail is cut back to its last whole line). A sub-agent reads the conversation that sent it as it stood at launch (`recall p:mNNNNN`) and the lanes of workers it started, no sibling's; the parent gets the report and the lane's name and reads it on demand (`recall a2:m00003`), never ingested. Trash, restore, prune, fork and the orphan sweep carry the folder with its session; with no session nothing is written.
- Evergreen model & provider discovery (`nexo-providers`, `nexo-agent`, `nexo-cli`): `models.dev` v2.0 provider-shard caching with HTTP `ETag`/`304`, 12h live `/models` TTL with deterministic jitter, `route_fp` config fingerprinting, cross-process `DiskLock`, non-destructive Last-Known-Good merges, `[providers.<p>.model_overrides.<m>]` (window, max output, pricing, vision, efforts), live local runtime context probing (`ollama`/`lmstudio`/`llamacpp`/`vllm`), adaptive single-retry HTTP 400 parameter sanitization (`SessionConstraints`), silent model reroute warnings, `[agent] prompt_profile = "standard" | "compact" | "minimal"`, and `nexo models --provider` with `available`/`stale`/`deprecated` status and source kind.
- TUI 1.0 & ecosystem polish: asynchronous `Ctrl+V` clipboard reads (Wayland/WSL/timeout-bounded image tools + non-vision model guard), GNU `screen` chunked OSC 52 passthrough, emulator-specific desktop notifications (Kitty OSC 99, iTerm2/WezTerm/Ghostty/Windows Terminal OSC 9, VTE/Konsole/foot OSC 777), safe OSC 8 hyperlink helper, `auto` theme re-detection on focus gain, deterministic Unix PTY harness test, MCP protocol negotiation up to `2026-07-28`, SHA-256 MCP tool-definition rug-pull detection (revoking `readOnlyHint` trust on mid-session mutation), opt-in `[mcp.<server>] defer_loading = true` with `mcp_search`, OAuth URL HTTPS/metadata SSRF guard, shadow Git index `/rewind` checkpoints (undoing shell edits without touching `.git/index`), headless `--max-budget-usd` (exit 6) and `--bare`, `nexo worktree prune --older-than <AGE>`, `schema_version` on config and session metadata, `cargo-auditable` SBOM embedding and GitHub SLSA build provenance attestations in `release.yml`, and managed-package detection (Homebrew/Scoop/WinGet) in `nexo update`.
- Proactive associative memory (`nexo-race/src/assoc_graph.rs`), Zone 0 `PinnedLedger`, and `TaskFrameStack` (`nexo-race/src/masking/frames.rs`): seals completed subtopics into bi-temporal EAV episodic cards with SHA-256 provenance, surfaces relevant closed episodes into Zone 3 via 3-step spreading activation (`d = 0.78`, `beta = 0.60`, bilingual EN/ES lemmatiser + paraphrase bridges) gated by four strict silence gates, and preserves literal negative user rules and repeated dead ends across explicit LLM compactions.
- Zero-mutation intake capping (`nexo-agent/src/intake.rs`): bounds oversized noisy `bash`/`grep`/`glob`/`web_fetch` outputs (`> 18k` chars) before history insertion (preserving head, middle error/test lines, tail, and exit code while archiving verbatim raw output under `<cache_dir>/intake/<sha256>.txt` with a `ref:sha256:` pointer), plus `web_fetch` output deduplication.
- `RACE-ColdBench v3` (`nexo-race/src/sim/coldbench/`, `examples/coldbench.rs`, `tests/coldbench_v3.rs`): deterministic 3-layer offline evaluation suite covering 6 work archetypes, 4 pricing/TTFT regimes, exact LCP cache + behavioral residual + convex distractor-rot modelling, an 8-dimension Pareto release gate, frozen single-turn counterfactual probe export, and live `nexo-bench` causal segregation (`rewrites > 0` vs `0`) + `pass^k`.
- Per-run `ModelRequest::cache_salt` isolation wired across Anthropic, OpenAI Chat, OpenAI Responses, Gemini, and `nexo-bench` (`Recorder`), plus causal-subset and `pass^k` breakdown in `nexo-bench` `summary.md` reports.
- Rich terminal Markdown and structured-output renderer in `nexo-tui`: GitHub-style callout cards (`> [!NOTE|TIP|IMPORTANT|WARNING|CAUTION]`), styled inline runs and semantic status colouring inside tables, live inline `#RRGGBB` colour swatches, LaTeX-to-Unicode math (`$...$`, `$$...$$`, `math`/`latex` fences with stacked fractions), native terminal Mermaid diagrams (`flowchart`, `sequenceDiagram`, `stateDiagram`, `pie`), directory trees (`tree` and auto-detected trees), `http`/`log`/`chart`/`bar` fences, titled code fences (`lang title="path"`), footnotes, and word-level intra-line diff emphasis in edit cards, permission dialogs and `diff` fences.
- Dual-graph coordination (`crates/nexo-agent/src/dual_graph/mod.rs`, on by default via `[agent] coordination_graph = true`): links an entity/coverage graph (edited files, verification checks, stale checks, facts) with a hot/cold execution frontier graph (causal lineage, union-find cold folding, ruled-out dead ends) in the request-only ephemeral tail and sub-agent briefings without breaking prompt caches.
- Status bar and `/context` show prompt-cache breaks with a short animation and a log of recent breaks (cause, age, and kept vs rebuilt tokens).
- Built-in `lead` sub-agent profile: coordinates up to 4 parallel workers, verifies each report with its own commands, and returns a short verified/failed/unverified summary.
- `/work` in the TUI: `/work <objective>` starts a Work run, `/work resume|pause|stop [slug]` controls it, a chip shows its progress and `/work` alone opens the run's graph (nodes, status, attempts, cost).
- `/worktree` (`/wt`) in the TUI: lists worktrees with their state and ahead/behind, shows a diff summary, merges, removes and prunes after a y/n. A dirty worktree is never removed.
- `/panel` opens on a board of cards when two or more sessions or lanes run: state, latest conclusion, to-do progress and the first pinned request.
- `Ctrl+F` and `/explore race` also find what RACE evicted from the model's view, marked `evicted` or `in view`, with shared-key relations.
- ACP: image prompts, slash commands (`available_commands_update`) and `session/list`.
- `/loop` survives closing nexo: loops are saved in the session and come back on `--continue` and `/resume`; an overdue loop runs once, then keeps its interval.
- Token savings: test and build output in `bash` is cut to failures and the summary (full log on disk), identical repeated `bash`/`grep`/`glob` output is answered by reference, `read` of a large file without a range returns an outline first, `[agent] explore_model` picks the model of read-only sub-agents, read-only follow-up steps use a lower effort, and sub-agent reports cite `path:line`.
- Versioned releases from `vX.Y.Z` tags, with a Homebrew formula, a Scoop manifest, WinGet manifests and `cargo binstall --git` metadata; Windows signing and macOS notarization run when their secrets exist.

### Changed
- The permission card says how long each key holds: `[a] this session`, while `A` saves the first rule in the project. The keys do what they did; `[a]` is not shown for a call that no rule can cover, as that is allowed only once.
- The condition of `bash` with `wait_until` is judged by the permission rules and shown on the card, like the command it holds back. A condition that only looks (`[ -e FILE ]`, `test`, `grep -q`) asks for nothing more; for any other the card offers its rule, after the one of the command when both are missing. A plain `[` or `test` command counts as a read.
- `bash` refuses `wait_until` together with `background: true`; it used to start the command at once and ignore the condition.
- The review of background commands (`job_review`) judges a command by its new output and by the request that started it, never by its silence. `nexo -p` therefore waits without end for a job that hangs in silence, and names it on stderr; run it under `timeout` where that matters.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys, purple and red are lighter. A terminal that does not say its background (GNU screen, the Linux and Windows consoles) gets no fills: borders separate the parts and plain text has the terminal's own colour.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys, purple and red are lighter. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts and plain text has the terminal's own colour. The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the next key or for the end of those 5 s.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts and plain text has the terminal's own colour. The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the next key or for the end of those 5 s.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts, plain text has the terminal's own colour, and code and accents have a tone that reads on black and on white (the terminal's own colour where its palette has none). The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the next key or for the end of those 5 s.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts, plain text has the terminal's own colour, and code and accents have a tone that reads on black and on white (on 16 colours, where none does, the terminal's own). The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the next key or for the end of those 5 s.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts, plain text has the terminal's own colour, and code and accents have a tone that reads on black and on white (on 16 colours, where none does, the terminal's own). The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the terminal to answer once more, or for the next key or the end of those 5 s when it answers nothing.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts, plain text has the terminal's own colour, and code and accents have a tone that reads on black and on white (on 16 colours, where none does, the terminal's own). The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the terminal to answer once more, or for the next key or the end of those 5 s when it answers nothing. The inline mode uses an answer that comes within 1 s and reads no later one.
- The default theme takes the fills of panels, cards, code, diffs and the chosen row from the terminal's own background, which nexo asks for once at the start: black, light, Monokai and others each keep their look, and text has a contrast of at least 4.5 on every fill. On `#272822` the fills stay as they were and only the softer greys and the red are lighter; text on a diff or a tint is fitted there alone. A terminal whose background is not known (GNU screen, the Linux console, all of Windows including Windows Terminal) gets no fills: borders separate the parts, plain text has the terminal's own colour, and code and accents have a tone that reads on black and on white (on 16 colours, where none does, the terminal's own). The same holds over a connection that takes more than 200 ms to answer: the start does not wait longer, an answer that comes within 5 s is taken out of what is typed, and until then an Esc pressed alone waits for the terminal to answer once more, or for the next key or the end of those 5 s when it answers nothing. The inline mode uses an answer that comes within 1 s; a later one is read as keys, and those allow nothing and trust no folder.
- The question about trusting a folder takes no answer from what was being typed: a key pressed before it was on screen, in the 0.4 s after that or in the middle of a word is ignored, as on the permission card.
- An active goal survives a failure that passes by itself: after a network cut, a busy or failing provider or a login not renewed yet it asks the same request again (30 s to 15 min between tries, 12 tries), and after the limit of a subscription login it goes on when the plan renews (3 times in a row at most). The goal shows the reason and the hour; Esc, `/goal pause` or a message ends the wait. A plan that is reset ahead of its hour ends the wait too. With a key billed per token, the goal does not repeat a request the provider may have billed and a limit of more than 15 minutes is not waited for; `nexo -p` is as before, and `[agent] goal_retry = false` turns it off.
- `/jobs` names each job by what it does: the description of the call that started it, or the useful part of its command. A row says how a job stands with its mark and a word only where the mark is not enough (`exit 1`, `stopped`); the command and the whole reason are under the list. `c` in the list copies the command, `y` the output.
- Opening a long session whose context has to be counted again is much faster (a 630 MB session on Linux: 18 s instead of 73 s), and the saved count is kept across releases that change neither the curator nor a library.
- That count now reads the messages on several threads: the same session takes 7 s instead of the 20 s of 0.3.3, both measured on a busy PC with 14 threads. A computer with one core gains nothing.
- Upgraded RACE masking planner and stubs (`nexo-race/src/masking/`): added `SymbolicFacts` middle extraction on non-stale stubs, re-read circuit breaker (`pinned_paths`) pinning any masked file that had to be re-read or recalled, 48k `voluntary_floor` eliminating premature cuts on short tasks, `flat_phi_guard = 1.5` preventing per-turn rewrite thrashing under `billing = "tokens"`, 90 % proactive `LongTier` cliff margin, no-progress loop detection (`>= 3` consecutive identical calls), tighter 2-step `TurnEvidence` expiry, and a Zone 3 fast silence gate.
- Reworked the built-in system prompts (`prompt.md`, `prompt_compact.md`) around sharper section structure (`Work`, `Proof and honesty`, `What nexo adds`, `Sub-agents`, `Code`, `Judgment`, `Answers`): adds peer-engineer judgment and anti-sycophancy rules, design-first foundations for new code alongside minimal-change discipline for existing code, requirement-by-requirement pre-completion checks, and structured teaching explanations, while keeping both prompts shorter than before.
- Under RACE (`auto`/`curator`), `/compact` now trims the context view on demand without calling the model or rewriting history on disk: bare `/compact` keeps only the current topic (`m0`, active topic turns/files, and ledger rules; all hidden items stay recallable), `/compact 50k` trims to a one-shot token target, `/compact -80k` drops that many tokens, and `/compact summary` keeps classic LLM summarisation.
- `[providers.<name>] billing = "api" | "plan" | "tokens" | "local"` says how a provider charges (worked out from the login and the address when unset; `nexo pricing` shows it). With `tokens`, a plan that counts every token alike, RACE weighs a cached token like a new one and sends as few tokens as it safely can (cold replay of the 29 public fixtures: 49 % fewer tokens than no curation, against 38 % before).
- RACE's default engine reads a cache price of 0 next to an input price as unknown (default ratio 0.1), not as a free cache that made every cut look unprofitable and let the view grow to the window; switching to a model without prices no longer keeps the last model's ratio.
- A model named with a reseller's prefix (`nan-gpt-5`) takes its context window from the catalogue's exact id after the first `-`; its price and largest reply stay unknown.
- Refined the default Monokai `nexo` TUI theme's Markdown typographic hierarchy (keeping Monokai's warm surfaces `#2f302a`/`#2b2c26`, transparent ground and `"Monokai Extended"` syntax highlighting, while assigning Monokai yellow `#e6db74` to `#`, purple `#ae81ff` to `##` and table heads, bright `#f8f8f2` bold to `###`/`**bold**`, warm bone `#d8d8d0` prose, and Monokai orange `#fd971f` to inline code) plus authentic `two-face` syntax themes for Catppuccin Mocha, Gruvbox, Nord and Dracula; updated built-in system prompts (`prompt.md`, `prompt_compact.md`) so models know which terminal visuals nexo renders natively.
- Removed the built-in OS sandbox capability (`--sandbox`, `/sandbox`, `[permissions] sandbox*`, `landlock` dependency, `nexo/docs/SANDBOX.md`); operators who want OS isolation wrap `nexo` in their own container, VM or sandbox.
- `nexo-bin` computes its decompiler cache-invalidation digest in `build.rs` instead of embedding 9 `.rs` source files in the compiled binary; `nexo-cli` now inherits all TLS/WebSocket dependencies from `[workspace.dependencies]`; `nexo-core::jobs::registry` recovers cleanly from poisoned mutexes instead of panicking.
- The built-in context engine is now called RACE; `race` is the policy name and `curator` remains an alias.
- RACE masking upgrade (`3ba0bd75`): prefix-aware suffix cuts excluding unsent tail messages from rewrite cost, marginal per-candidate filtering with tool-kind reuse priors, Wilson EOQ with a Lindy horizon, free cold-cache sweeps past the provider cache TTL, undigested reading-burst protection, and expiry bounds on historical tail evidence.
- Multi-subagent and TUI performance (`d3565ab7`): incremental `TurnEnd` invalidation, 12 Hz beat pacing instead of 60 FPS polling on active tool cards, input-prioritized event loop, cached `/panel` tree, offloaded RACE curation and `ProjectStore` I/O on `spawn_blocking`, bounded parallel `grep` threads, and reduced lock contention on sub-agent delta streaming and tool dispatch.
- `/cost` and `/usage` fetch fresh plan usage on demand.
- A goal waits for the person only when the model calls `goal` with action `wait`. Its text is saved with the goal and shown as `waiting: <reason>`, apart from stall pauses; a `GOAL WAIT` line in a reply no longer drives the state.
- Codex `ultra` effort is used when asked, and an effort the model does not take is reported instead of silently lowered.
- A turn in a very long session starts sooner: cut outputs are found by key and the known output lines are kept between turns. In a session of about 700 MB the request left after about 3.5 s instead of 7 s.

### Fixed
- The rule offered with "allow always" covers the command it is offered for: a command without arguments and a line of several commands were asked about again. A line no pattern can cover is offered word for word, and its rule tells spaces inside quotes apart.
- A deny rule such as `bash(cat *)` also holds for a command that only reads; it was passed over.
- A `bash` command runs without a question only when it reads and every word of it is plain: text, quotes, and a variable that stands alone, before a `/` or inside a word (`$f`, `$D/a`, `src/$f.rs`). Anything else, such as `find . $e-delete`, `$'-delete\0x'` or a variable in a `sed` script, is asked about like any other command. The line has to read the same way in bash and in a plain `sh` such as dash, the `/bin/sh` of Debian and Ubuntu, which has no `$'..'` (`cat $'\' ; touch y ; cat '\'` runs `touch` there).
- Saved allow rules no longer cover an expansion that evaluates (`${x:=..}`, `$[..]`), a quote inside `"${..}"`, or, for `git`, `find` and `env`, an option that an empty variable leaves (`find . $e-delete`) and any expansion that is not a plain variable (`"$@"`, `${x/a/b}`).
- Deny rules and the block on destructive commands read a line as bash and as a plain `sh` do.
- Deny rules see a command that follows a quote inside `"$(..)"` (`echo "$(echo "'")" ; rm y`), and refuse a line that shells read in different ways: a `$'..'` with `\0` inside a word, an octal above `\377` or `\x{`, or a lone `'` inside `"${..}"`.
- A `wait_until` shows what its condition answered, and a message of yours ends the wait.
- Sessions in tmux are found also when nexo runs without a UTF-8 locale.
- A background command that ends and leaves a process running says under which job it goes on, and that process is shown as `ended`, not as failed, when it stops.
- A stored login (Claude, ChatGPT, xAI) whose renewal fails for a moment no longer ends the turn, pauses the goal or stops the sub-agents: nexo waits, says so and asks again, within the usual retries. The login is renewed five minutes before its token expires, and the token is used while it still works.
- A PC that wakes from sleep before its network no longer loses the request or its sub-agents: nexo asks again for at least 31 s, and for a minute in a sub-agent, when no connection could be made. A login token that ended meanwhile is renewed before the next try.
- A renewed login that cannot be saved, as on a full disk, is kept and used while nexo runs, with a warning, instead of "the login has ended" at the next request. A login of an MCP server that is renewed while Esc is pressed is saved too.
- A login that has ended is told apart from a sign-in server that failed: it stops at once and names the exact `nexo auth login` command. When the vendor says at the sign-in when the login ends, nexo warns during its last three days and `nexo auth list` shows it.
- A ChatGPT login shared with the Codex CLI survives both renewing it at the same moment.
- `nexo -p` no longer waits without end for a well-known server (`python3 -m http.server`, `vite`, `uvicorn`...) the agent started in the background: once it has been silent for 10 minutes, the run ends, stops it and says so (Linux and macOS). Every other job is waited for as before.
- `jobs` takes `timeout`, the name models use for its `wait`, and a call with an argument the tool does not have is answered with the names it takes.
- Windows: the complete output of a long command is saved, as on Linux and macOS.
- Pictures an MCP server returns reach models that can see, under the limits of `read`.
- Browser: `upload` says when the page got no file, and takes several files or a folder. A folder asks for permission, except where every call is allowed.
- `/jobs`: output and jobs that arrive while the window is open stay in sight; the newest lines could fall under its edge.
- `--wire`: a broken tool call, a blocked prompt or an empty reply from Gemini is recorded as an error with its reason.
- Sub-agents ask again when a reply is cut short or the provider is overloaded, instead of stopping at the first failure. Their replies are no longer dropped after 300 seconds on providers that take a reply limit.
- A sub-agent whose reply is cut while it is still thinking keeps the work it had done and is asked once more for its report.
- `--effort` now also decides whether thinking is cut at `agent.reasoning_budget`: with a level set, long thinking is no longer interrupted.
- Messages that could not be saved because the disk was full are written when the session closes, if there is room again.
- Long sessions with Claude Fable and Mythos 5.1 and later no longer stop with an error when earlier history was trimmed or changed: the thinking that no longer fits is left out.
- Sub-agents on Claude 5.5 and later start with the same room to think and answer as the main agent when the model's largest reply is known, and never ask for more than the provider announces. With a reply size other than the default they start with that size, and with a spend limit they do not start with more than before. A reply that is cut is asked for once more, with up to twice the room, only if there is room left to give.
- When Claude thinks without showing it and gives no answer, nexo asks it to go on.
- `nexo -p` ends with exit code 1, not 0, when the model only thought and never answered.
- A provider with a wrong protocol, a bad address or no model is named with its file and setting: `nexo -p` stops before the first request it would send there, and the start screen and `nexo doctor` show what to correct.
- A reply the provider stops over its content is no longer asked for again when the model had been thinking. With `--json-schema` it is still tried once more, as any answer that does not fit.
- `nexo auth login anthropic-oauth` always prints its link in the terminal, so you can sign in over SSH; the sign-in window keeps the page and the code whole when it is narrow.
- `--wire` keeps the full streamed reply and usage, and marks a reply that is cut or fails half way as an error.
- Responses keeps current-turn reasoning after job notices.
- Responses prices reported cache writes separately.
- Sub-agents keep your messages separate from tool results.
- Lines of a kind that only a newer nexo knows, and usage lines that this one cannot read, are kept when a compaction or a rewind writes the session file again.
- One damaged display copy of a tool output no longer stops the whole session from opening: the output is kept and only its rich display is lost.
- A session that was killed between a command and its saved result no longer tells the model, on resume, that the command did not run. It says that no result was saved, that the command may have run and that it must be checked before it is repeated. A result that was saved is given back. A sub-agent's command that you stopped half way is not reported as "did not run" either.
- `--trajectory`: a command that was running when the run was interrupted or failed is no longer recorded as "not run"; the entry says that no result was saved and that it may have run.
- A Mermaid flowchart with a character wider than a byte outside its brackets (`A --> B · C`) ended nexo, and every later start that drew the same reply ended it again: the arrow search cut the text inside the character (`nexo-tui/src/render/markdown/mermaid/flowchart/mod.rs`). Arrows are only looked for at ASCII bytes now. Beyond this bug, what is drawn from text a model or a tool wrote runs contained (`terminal::contained`): a renderer that panics leaves its block as highlighted source, or the reply as plain wrapped text, the screen stays, and the panic hook writes one report per place instead of ending the session. A test inserts `·`, `é`, `漢` and `🦀` at every place of every diagram kind and of a reply with tables, math, charts, trees, HTTP, logs and diffs.
- The window check measures the request as it goes out, not an estimate of the history (`nexo-providers/src/compiled.rs`, `nexo-agent/src/meter.rs`). Each request is compiled into the exact body its adapter sends and counted there: the provider's own count of an earlier request that starts the same way is taken exactly (anchors), the rest is counted in o200k BPE string by string, images and files at a calibrated size. The factors are learned per endpoint and model (a mean and an upper envelope that rises at once and falls slowly), kept between runs in `meters.json`, and a usage report below what the text alone takes is not believed. What an adapter leaves out (reasoning a gateway is not sent, another model's thinking) is not counted, with no rule per protocol. `window_fit` re-plans each view with the ratio measured on the last one before any refusal, and an error that names the request's tokens anchors it. A 1M-token session on a chat gateway was refused for 73k tokens of thinking it was never sent; the 4/3 first ratio and the byte-for-byte reserves are gone. Where the meter's upper count passes the window and its likeliest does not, the provider's own count endpoint decides before anything is cut (Anthropic `messages/count_tokens`, Responses `input_tokens`, Gemini `countTokens`; once per request, 15 s at most); an endpoint that refuses is remembered and not asked again.
- Long runs on Anthropic models with thinking were refused as "request over the window" at about 40 % of it: each signed thinking block was reserved at one token per byte on top of the estimate. It now counts as text through the ratio learned from the provider's counts (window fit, curator view and `side_fits`); other protocols keep the reserve.
- Security & audit hardening: project skill trust gate, Unicode invisible/bidi stripping in untrusted skills/instructions and browser DOM text, `@import` path traversal blocking, `git -c core.fsmonitor=false -c core.hooksPath=/dev/null` across all repository inspections, cloud metadata/link-local SSRF blocking (including post-redirect `remote_addr()` verification) in `web_fetch`, CRLF mixed-ending preservation in `edit`, browser sandbox-first launch + scheme filter + `Drop` cleanup, 256-bit CSPRNG + constant-time token comparison + `0600`/`0700` state + 4 MiB TCP cap in `nexo-dbg`, `0700` socket dir + peer-credential checks + bounded concurrent handlers + session cost/turn/time caps in `nexo-supervise`, checked offset arithmetic in `nexo-binmagic`, usage-before-error accounting on streaming failures, frozen mid-session `task_context` and ephemeral `ultra-multi-agent` notes for KV-cache stability, cancellable `pre_compact`/workflow hooks, off-mutex session `sync_data()`, and secret filtering in permission rule suggestions.
- Anthropic prompt-cache breakpoint placement when `trailing_ephemeral > 0` now scans backwards for a cacheable non-thinking block instead of landing on an ephemeral tail block; OpenAI Chat enables `prompt_cache_key` opt-in via `extra.prompt_cache_key` and maps `gpt-6*` to `max_completion_tokens`; OpenAI Responses recognizes `xai` reasoning models.
- Safe model discovery & reseller prefix hardening (`nexo-providers`, `nexo-agent/src/limits.rs`): blocks model-family prefixes (`o4-mini`, `gpt-*`, `claude-*`, etc.) and generic tier suffixes (`*-mini`, `*-auto`, `*-beam`) from colliding with single-token catalogue entries, isolates `models.json` atomic writes with per-PID temp paths, parses numeric `/v1/models` prices while rejecting negative sentinels (`"-1"`) and `"0"` string windows, gates local server probes (`ollama`/`llama.cpp`/`lmstudio`/`vllm`) on `on_this_machine` so remote URLs are never misclassified as local hardware, and lets tighter server-advertised `/v1/models` windows narrow loose catalogue guesses.
- Prompt-cache stability on automatic prefix-cache providers (`openai-responses`, `openai-chat`, `copilot`): RACE pins tail blocks (including the coordination graph) per epoch instead of mutating trailing blocks every round, mid-turn `step_effort` downgrades are skipped where changing effort invalidates the cache, learned `tok_ratio` is persisted across `--continue` resumes, `Race::take_host_settings` preserves restored epochs and `pin_tails` across small calibration shifts, and LongTier cliff defense skips forced cuts when unmasked prose already keeps the prompt above the cliff.
- Warn when a provider cuts or stops a reply due to `FinishReason::ContentFilter`.
- RACE on small windows: recent tool results under 2,000 characters, images and bursts of long results could overflow a tight budget; they are now paged and evicted within it.
- A session that holds only loops is no longer deleted when released.
- A permission or a question that opens while you type no longer takes your letters as its answer. The draft keeps the keys, the card says `↓ to answer`, and nothing is sent or allowed until then. A key with Ctrl or Alt answers nothing either, and a late `/tree` or `/trash` no longer replaces an open card.
- Undo brings a deleted `[Pasted text]` back with its text, not only its label.
- A request typed before there is a model waits in the draft instead of being refused as a key. What may be a key stays hidden and is not kept.
- `/jobs`, `/mcp`, `/export` and other commands typed whole run with Enter instead of opening the folder they are listed under.
- `--resume` and `--continue` say why a session cannot be opened and end with exit code 1, instead of opening a window that answers nothing.
- A message copied with the mouse leaves its clock out, an empty reply says so, and the card of a refused request shows the provider's reason.

## 2026-11-27

### Added
- `nexo --wire` records every request to the model as sent, with its answer, the curator's view and the window fit, and keeps a live report beside them; `nexo wire --open` opens it (see `nexo/docs/WIRE.md`).

### Fixed
- Choosing another provider (`--provider`, `NEXO_PROVIDER`, or a project `config.toml` that names one and no model) runs that provider's own default model, not the model set for the previous one. `--provider X --model M` is `X/M`, and `--model provider/model` switches the provider too. A `task` that names a provider and no model uses that provider's default.
- A curator view that passed the model's window by a little, with images in the history, was refused ("request over the window") with no way out: the curator now cuts it again, up to three times, before refusing.
- After the context policy failed, the whole history was sent with no fitting; the fitting curator now brings it under the window.

## 2026-11-17

### Added
- Ready-built releases for macOS (Apple silicon and Intel): `install.sh`, `nexo update` and the GitHub Action download them, checked against their SHA-256.
- Fixes for macOS: browsers are found as app bundles, Option+arrow jumps words, and the clipboard, notifications, sandbox paths and case-folding permission rules work there. macOS is not yet tested in CI.
- `nexo dbg` and the `debug` tool: run a program, break, step, watch, read variables from DWARF, hook a function with typed arguments and trace library calls, on Linux, Windows and macOS (Intel). System call tracing works on Linux only.
- The debugger also reads Linux core files and Windows minidumps, debugs 32-bit Linux programs, follows forked children, sets breakpoints in libraries loaded later, and calls a function in the live program.
- More debugger commands: launch options (env, cwd, aslr, argv0), `dump` to a file, frame selection with `up` and `down`, block coverage with named snapshots, and the gdb commands you already type.
- `nexo dbg` can connect to a gdb stub, and on Linux it can serve itself as one on 127.0.0.1 for other gdb tools.
- `nexo bin` reads more files: Mach-O, AArch64 (disassembly, functions, xrefs), 32-bit x86, WebAssembly, .NET, JVM classes, PDB symbols and separate debug files.
- On x86 programs, `nexo bin` can decompile to C, emulate a function, show control flow, slice data flow, and assemble bytes. It can also diff two builds, patch bytes and match library signatures.
- `nexo re --mcp` serves the reverse-engineering kit to other tools over MCP; without `--allow-changes` it is read-only.
- The `browser` tool and `/chrome`: nexo drives your own logged-in Chrome through an extension, or a session browser, reads pages as a tree, and records the page to an animated GIF.
- `nexo team` and the `/team` window: background routines that run on a clock, with `team add` and `team start --now`.
- `/panel` shows this session, its sub-agents, team routines and other sessions as one tree; `nexo sessions live` lists them as text or JSON.
- You can type a message into another live session on this machine and open a sub-agent's conversation from `/jobs`.
- Status bar: a cache miss chip, the cache share in `/context`, the active session, and how much of a subscription plan is left (also in `/usage`).
- Calm motion in the screen: the logo ignites when a session opens, a breathing line while the agent works, and a welcome galaxy.
- Windows open on a dimmed backdrop and all line up the same way; help can be filtered, and there is a settings window.
- `/goal` subcommands (pause, resume, clear, done) are understood by their first letters, and a goal pauses when its work changes nothing.
- Workflows: a file of phases and steps runs its sub-agents in order, reports each step, and can be stopped.
- `ultracode` agent plans can be approved and run, and past costs are shown.
- Shared memory between sessions, and `note` can replace or forget one saved rule.
- A plain click on a link in the transcript opens it.
- A session is titled by your own words, and every theme switch shows.
- A local provider you configured is scanned at its own address, so a local server with no key unlocks the home screen; providers named by a preset are scanned the same way.
- `grep` shows at most N matches per file and says how many it left, and searches files in parallel.
- Apache-2.0 license; every build ships LICENSE and the third-party notices.

### Changed
- Pressing Esc stops a request, tells the model so, and keeps what you typed meanwhile: messages queue and run as one request on the next turn, and show at once in the transcript.
- A model with a small window gets a shorter prompt, shorter tool text and a fitted request; MCP tool text and replies are held to what the window leaves.
- The curator keeps its state next to each session, so a resume replays only what came after, and it reads more kinds of text.
- The 1-hour prompt cache is written when your pauses make it pay, and every call carries about 640 fewer fixed tokens.
- Startup is faster: the first screen does not wait for MCP servers, and only what the session list shows is read.
- On a subscription, cost reads as API value, and the model picker lists every chat model a ready provider serves.
- A file the model wrote in full, unchanged since, is not attached again when you name it. A short line says so instead.
- A bash call outside the sandbox or detached always asks, and the permission dialog for an MCP call shows every argument.
- The default screen is quieter: a finished turn leaves time and cost, and the rest opens on demand.

### Fixed
- Bash permission check: `sed` with write or execute flags, `rg --pre` and similar are no longer treated as read-only.
- AltGr characters type correctly on Windows consoles.
- A shell command that ran to completion is never shown as failed.
- A reply cut at the reasoning budget is sent again with less thinking.
- A long draft stays in place, pastes go to the search bar, and the text above a streaming reply no longer slides down.
- The status bar keeps whole parts by priority, shows local time and fresh token numbers.
- Resume reports no replayed calls as new in `nexo -p --resume`.
- The Windows debugger no longer fails a wait that only timed out.

## 2026-11-10

### Added
- Benchmark pages: nexo against Claude Code and against Codex CLI on the same model, with the plan published first.
- Sessions remember their provider and model and come back on them.
- Status bar items answer a click; the curator label says by how many tokens it changed the window in use.
- Models with a window of 32k or less get a compact prompt and compact tool text.
- Claude 5.5 models: adaptive thinking, effort and real prices.

### Changed
- Tools and system text stay fixed for the whole session, so the prompt cache survives each new message.
- Steps that follow each other go in one reply, and a failed one stops the rest.
- After the check that proves the last change passes, the agent answers at once.
- `read` returns at most 64k characters and says how to read on.
- Subscription providers cap the window at what their backend allows.
- The install scripts pick the file for the current system, and CI runs them.
- The curator prices each decision by the view and what is new, not the whole history.
- The front page and the guide are shorter and match the code.

### Fixed
- First-run errors name the file, the key and the next step; the first screen answers `/help`.
- `web_search` stops retrying a refused search; `web_fetch` handles 404 and 410.
- A reply that only reasons past `agent.reasoning_budget` is cut and retried without doubling the output.
- `update` help says what it really does.

## 2026-11-09

### Added
- `/sent` shows the last request exactly as the model got it; your own message shows only what you typed.
- `note` saves global and project rules; `[compat] claude_code` ignores Claude Code files; `nexo prompt --tools`.
- Ctrl+click opens a link in the transcript; clicking the goal opens its window.
- Enter on an empty draft sends the queued request now.
- Whole-file receipts, one-line unchanged re-reads, data files checked by format, and a `$NEXO_TMP` folder for commands.
- Language-server diagnostics in `edit` and `write` results.
- The bench times out a stuck run, records why every run stopped, and adds long-session tasks.

### Changed
- The curator rewrites the view at epochs, indexes the history by key, and keeps a 20k to 80k working window.
- A model with a large window gets its largest reply from the first request.
- Edits that change nothing, identical writes and edits after an outside change are refused.
- README shows current numbers, the harness race and a new demo.

### Fixed
- Esc after an interrupting Esc no longer opens the rewind picker.
- The global config folder is never taken as a project; home skills are listed once.
- No project files are attached outside a project.

## 2026-11-08

### Added
- `/diff` viewer, `/add-dir`, `/memory`, `/note`, `/logout`.
- `nexo "request"` opens the session and sends it; `-i` attaches an image, and so does dropping one on the terminal.
- `edit` takes several changes to one file; `read` takes several files and Jupyter notebooks.
- `edit` and `write` show the lines around the change and report compiler errors in the edited file.
- `wait_until` polls for a condition instead of a fixed sleep.
- Oriented start: a project map in the prompt and files named in a request attached.
- `agent.close_on_verified` ends a turn after a passing check (off by default).
- Session panel and supervisor: mechanical watch, check-in per stopped turn, sturdier states.

### Changed
- Nine commands fold into their parents and stay typable as hidden aliases.
- The default theme is nexo, with dark second.
- `nexo bench` is a cargo feature (on by default).
- `nexo update` retries a busy release server and shows progress.
- Shorter tool descriptions.

### Fixed
- A failed update on Windows restores the old program.
- A config file that cannot be read is not overwritten by a remembered rule.
- Parallel tool calls numbered index 0 stay separate.
- Ctrl+U cuts to the start of the line; long diff and code rows end in an ellipsis; a pasted chip deletes as one unit.

## 2026-11-07

### Added
- Subscription usage in the status bar, `/usage` and `nexo usage`.
- `/fast` switches to a model's fast twin and back.
- Images are read by the model (PNG, JPEG, GIF, WebP, PPM, PGM, BMP); `grep` has a multiline option.
- `bash` can detach a background service; a "command not found" note appears when a script exits.
- Trust prompt before the first request in a folder with project hooks, servers or commands.

### Changed
- Fewer steps per task: todo and note ride with real work, one verification.
- The prompt asks for the soonest correct path and proof of done from command output.
- Picking a model of another provider switches the provider too.
- The OpenAI prompt cache key is sent by default only on OpenAI and a ChatGPT login.

### Fixed
- Bundled Mozilla roots are used when the system CA store is empty; TLS setup never panics.
- Claude Code's user hooks at the home folder are ignored.
- Commands that would wipe the machine are never run.

## 2026-11-06

### Added
- `/review`, `/commit`, `/pr` and `nexo review`.
- Agent Skills: `SKILL.md` discovery, a `skill` tool, `/skills`.
- Reads `CLAUDE.md`, `@imports`, `.claude` and `.codex` commands and agents.
- Headless contract: output and input formats, limits, tool filters, JSON schema, exit codes.
- MCP over HTTP with OAuth, `nexo mcp add/list/remove/login`, `.mcp.json`, a `/mcp` window.
- `nexo acp`, an Agent Client Protocol server for Zed, JetBrains and Neovim.
- GitHub Action and GitLab CI template for review and `@nexo` comments.
- Hooks with 11 events, JSON decisions and matchers.
- OS sandbox for `bash` (Landlock, bwrap, sandbox-exec) with `/sandbox` and `--sandbox`.
- Git worktree isolation: `nexo --worktree`, `nexo worktree`, isolated sub-agents.
- `nexo export` (HTML, Markdown, JSON with redaction) and a local audit log.
- Plugins with a marketplace, and a managed policy file administrators control.
- A first-run model setup with sign-in cards.
- A guess at the next message in the empty input, taken with Tab or Right.

### Changed
- The model setup groups models by provider and stays locked until a model works.
- Subscription models show the API value as included, not as spend.
- Releases keep only the last five builds.

### Fixed
- Windows paths drop the `\\?\` prefix so allow rules, worktrees and plugin sources match.
- A stale Codex CLI login is renewed at sign-in.
- Runs of `nexo -p` are left out of `/resume`.
- Rate limits are never learned as windows; the spend file is locked and backed up.

## 2026-11-05

### Added
- Ready-built releases for Linux and Windows (x86_64 and ARM) from every passing `main` commit.
- Install scripts, a daily update notice and `nexo update`.
- A goal loop with `/goal pause` and `/goal resume`.
- Mail between live sessions (`/msg`, `send_message`, `list_sessions`).
- A to-do window with progress, jobs window, inline word completion and clean box-aware copy.
- Folded groups of tool calls; the commit shows in `--version`, for example `0.1.0 (54e9541)`.
- Themes: Monokai colours and a grey layout; a colour for every cost.
- Polyglot benchmark (Aider's exercises) and DeepSeek results; `deepseek-v4-pro` with a 1M window.

### Changed
- The built-in prompt is rewritten and always comes first; `~/.nexo/prompt.md` adds your own after it.
- Background commands get a review that answers CONTINUE or STOP.
- The agent checkpoints at the tool-round limit instead of stopping.

### Fixed
- A call cut at `max_tokens` says how to fit the next one, and its arguments leave the history.
- A repeated failure for the same cause says so in one line.
- Rule paths with `..` are normalised; non-regular files are refused.
- Sub-agent rounds cut by the server are asked again.

## 2026-11-04

### Added
- First public version: a terminal coding agent for any model API, with a cache-aware context curator.
- CI on Linux and Windows; README, SECURITY and CONTRIBUTING.
- `nexo bench` with `--key -` (key from stdin), `--price` and `--budget`.
- Sub-agents on another model or provider, running at the same time.
- Heavy and noisy session benchmarks, with charts.
- Timestamps in the interface, queued message editing and a status line.

### Changed
- A small window caps the reply at a quarter of it; the view is fitted in the provider's own count.
- Shell cards name the shell that runs them.

### Fixed
- Session locks survive pid reuse, other hosts and filesystems without hard links; a paused holder is named.
- A reply of only reasoning no longer ends the request.
- Untrusted projects cannot lift spend limits; the auth store is under an OS lock.
- Runs that read outside their working directory are marked contaminated in the bench.

<div align="center">

<img src="docs/img/logo.svg" width="220" alt="nexo">

# nexo

### The coding agent that doesn't run out of context.

**Fewer steps. A fraction of the tokens. Nothing summarized away.**

<img src="docs/img/hero-tui.png" width="880" alt="A real nexo session, unedited, in a terminal window: deepseek/deepseek-flash runs the failing tests of a small invoice module, fixes two bugs in src/invoice.js (the diff is on screen) and replies with a table of each function, its bug and the fix. The status bar shows the context tokens and the session cost, 0.0020 dollars; the turn line shows 3 steps and a 93% cache hit">

<sub>A real session, unedited: deepseek-flash runs the tests of a small invoice module, fixes the two bugs and answers with a table. 3 steps, 93% cache hit, $0.0020 for the whole session (<code>[ui] detail = "full"</code>).</sub>

[**Meet RACE**](#meet-race) · [**Install**](#install) · [**Proof**](#proof) · [**How it works**](#how-it-works) · [**Providers**](#providers) · [**Full guide**](nexo/README.md)

[![CI](https://github.com/Locotir/nexo/actions/workflows/ci.yml/badge.svg)](https://github.com/Locotir/nexo/actions/workflows/ci.yml)
[![Rust 1.89+](https://img.shields.io/badge/Rust-1.89%2B-000000?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache%202.0-2a78d6)](LICENSE)
[![Linux | macOS | Windows](https://img.shields.io/badge/Linux%20%7C%20macOS%20%7C%20Windows-supported-52514e)](#install)
[![Providers](https://img.shields.io/badge/providers-21%20built--in%20%2B%20200%2B-1baf7a)](#providers)
[![PayPal](https://img.shields.io/badge/PayPal-support%20nexo-00457C?logo=paypal&logoColor=white)](https://www.paypal.me/locotir)

</div>

```sh
curl -fsSL https://raw.githubusercontent.com/Locotir/nexo/main/install.sh | sh    # Linux and macOS; Windows and source below
```

nexo is a terminal coding agent written in Rust, for any model provider. At its core is **RACE, the Relation Algorithm Context Engine**.
Most agents drag their whole history into each call until the window fills, then squash it into a summary.
RACE keeps the whole history on disk and sends the model a small, cache-friendly view with exactly what the next step needs.
The result: work gets done in fewer steps, and your subscription or API credit goes 1.3x to 4.6x further.
It runs as a full-screen TUI, headless for scripts and CI, or inside editors over the Agent Client Protocol (ACP).

| | An agent that compacts | nexo |
| --- | --- | --- |
| The window fills up | a summary replaces the work | nothing is summarized, the history stays on disk |
| The exact error line from early in the session | gone with the summary | comes back by itself when a step names it |
| The provider's prompt cache | restarts after each compaction | keeps hitting: the view is rewritten only when it pays |
| Something you said an hour ago | buried, or contradicted by a tool | pinned, and any conflict is flagged |
| Your quota | burns through it | 2.7x to 4.6x more work per dollar on Claude and Gemini |

## Meet RACE

<p align="center"><img src="docs/img/race-engine.svg" width="900" alt="How RACE works: the full history stays on disk; the engine squeezes logs, masks old tool output into stubs that can be recalled by id, remembers files, facts, conflicts and open failures, and rewrites the cached prefix only when it pays. The model sees a locked first message, a byte-stable cached prefix and one fresh tail with the evidence for this step. 11 steps against 26 to 28, 6x smaller peak context, 3.2x more Claude and 4.7x more Gemini per dollar, zero summaries."></p>

1. **Squeeze.** Build logs and test output are folded the moment they arrive. Repeated lines collapse, nothing is guessed or paraphrased.
2. **Mask.** Once a tool result is old, the model sees a one-line stub with its id, size and path. One `recall` brings back every byte.
3. **Remember.** RACE tracks the files you are editing, the facts you stated, and the failures still open. When a tool contradicts you, the model sees a `[CONFLICT]` line instead of silently picking one.
4. **Pay-off gate.** Rewriting the prompt breaks the provider's cache, so RACE only does it when the savings beat the rewrite at your provider's real prices. On Gemini, where cached tokens still cost a quarter of the price, it trims hard. On DeepSeek and Codex, where cached reads are almost free, it mostly leaves the cache alone.

Each call then gets one fresh tail at the very end: the exact lines from hidden history that this step needs, quoted word for word. The prefix in front of it stays byte-identical, so the cache keeps hitting at 90% and up.

## Install

**Linux and macOS** (Apple silicon and Intel; downloads the ready-built file, checked against its SHA-256, to `~/.local/bin`):

```sh
curl -fsSL https://raw.githubusercontent.com/Locotir/nexo/main/install.sh | sh
```

**Windows** (PowerShell, to `%LOCALAPPDATA%\Programs\nexo`):

```powershell
irm https://raw.githubusercontent.com/Locotir/nexo/main/install.ps1 | iex
```

On macOS the file is signed ad hoc and fetched with `curl`, so Gatekeeper stays quiet. If you download it in a browser instead, clear the quarantine mark first:
`xattr -d com.apple.quarantine ./nexo-macos-aarch64 && chmod +x ./nexo-macos-aarch64` (use `nexo-macos-x86_64` on an Intel Mac).
From source on any system: `cargo install --locked --git https://github.com/Locotir/nexo nexo-cli`.
From a versioned release (`vX.Y.Z`): `brew tap Locotir/nexo https://github.com/Locotir/nexo && brew install nexo`,
`scoop bucket add nexo https://github.com/Locotir/nexo && scoop install nexo`, or `cargo binstall --git https://github.com/Locotir/nexo nexo-cli`.
CI runs both installers on Linux, Windows and macOS, each on x64 and ARM, and all of them pass.

nexo checks for a newer release in the background; `nexo update` installs it. Turn the check off with
`[ui] update_check = false` or `NEXO_NO_UPDATE_CHECK=1`.

### Uninstall

For the shell installer, remove `~/.local/bin/nexo` (or `nexo` in `NEXO_INSTALL_DIR`) and remove the lines marked `# nexo` from your shell startup files. Remove `~/.config/fish/conf.d/nexo.fish` if the installer created it.
For the Windows installer, remove `%LOCALAPPDATA%\Programs\nexo` (or the folder set by `NEXO_INSTALL_DIR`) and remove that folder from your user PATH in Windows environment settings.
For package installs, run `brew uninstall nexo`, `scoop uninstall nexo`, or `cargo uninstall nexo-cli`, respectively.
The installers may also install Rust and C/C++ build tools when building from source. Remove those separately if no longer needed.
To remove settings, credentials, sessions and cache, delete `~/.nexo` (`%USERPROFILE%\.nexo` on Windows), and any custom `NEXO_CONFIG_DIR`, `NEXO_DATA_DIR`, `NEXO_CACHE_DIR` or `NEXO_AUTH_FILE` paths. Project `.nexo` folders can contain settings and worktrees; inspect them before removal.

### Code signing policy

Windows builds of tagged releases (`vX.Y.Z`) will be signed through SignPath once the project is accepted.
Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).
Committers and reviewers: [Locotir](https://github.com/Locotir). Approvers: [Locotir](https://github.com/Locotir).

Privacy: on its own, nexo only makes these requests. It checks GitHub for a newer release, sending its user agent and build commit; turn this off with `[ui] update_check = false` or `NEXO_NO_UPDATE_CHECK=1`. It refreshes the models.dev model catalogue when it is old, asks the providers you set up for their model lists, and reads the plan usage of providers you signed in to, with the credentials you saved. These three have no switch of their own; block them with network controls if you need to. With `[ui] suggest = true` (the default), a finished turn sends one more request to your model provider to suggest your next message; set it to `false` to stop it. Model calls, logins, web tools and MCP servers reach their services only when you use them, under those services' own privacy policies.

## First run

```sh
export DEEPSEEK_API_KEY=...      # or ANTHROPIC_API_KEY, OPENAI_API_KEY, GEMINI_API_KEY, ...
cd your/project
nexo                             # full-screen interface
nexo -p "run the tests and fix what fails"   # headless: prints the reply
nexo --continue                  # resume the latest session here
nexo doctor                      # checks files, provider, model and key with one live call
nexo --provider ollama --model qwen3:8b       # no key: a local model. --provider alone runs that provider's own default, not the model set for the previous one
```

<p align="center"><img src="docs/img/demo.svg" width="880" alt="nexo fixing a failing test in the terminal"></p>

<sub>Recorded from the real TUI playing a scripted session: the replies, tool results and figures on screen are sample data.</sub>

The status bar shows context use and cost, and you can click it. The screen stays quiet by default;
`[ui] detail = "full"` brings back every figure and key hint. Each session reopens on its own provider and model.
Pick a policy in `~/.nexo/config.toml`: `[context] policy = "race"` (`auto | plain | compact | race`).
`[ui] tab_progress = "auto" | true | false` shows the turn (and the to-do count) as progress in the terminal tab or taskbar (OSC 9;4; auto: Windows Terminal, WezTerm, Ghostty 1.2+, iTerm2 3.6.6+, ConEmu). Shift+Enter is a new line where the terminal speaks the kitty keyboard protocol.

## Proof

<p align="center"><a href="#proof"><img src="docs/img/hero.svg" width="900" alt="Proof summary: RACE engine replay (2026-12-02, fce21406) achieves 3.20x Claude 5m quota, 4.72x Gemini quota, 11 steps against 26 to 28 on a 20k window, and 43k peak context against 249k plain. Live runs on the same model (2026-11-10, bf57ed4): 40% fewer tokens and 100% completion against Claude Code; 41% fewer input tokens and 0 compactions against Codex CLI."></a></p>

Engine benchmarks on current main (2026-12-02) and live head-to-head runs on the same model (2026-11-09 to 2026-11-10). Every chart carries its date and commit, and the setup and limits sit one click under it.

### The engine, head to head

**Same 122-call session, five context strategies. RACE never rereads a file, never touches your first message, and costs a third of plain on Claude.**

<p align="center"><img src="docs/img/race-bench.svg" width="900" alt="Same 122-call session at list prices. Claude 5 minute cache: 7.97 dollars plain, 2.49 with RACE, 3.20x. Claude 1 hour cache: 8.55 against 3.09, 2.76x. Gemini: 7.34 against 1.55, 4.72x. Codex and DeepSeek: 1.08 against 0.83, 1.31x. Peak context: plain 249k, masking 199k, autocompact 169k, RACE 43k."></p>

On a tight 20k window, with tasks that need a detail buried in hidden history:

| Strategy | Tasks solved | Steps | Fixes an error in one step |
| --- | --- | --- | --- |
| Plain | 0 of 8 (37 overflows) | 36 | 0 of 2 |
| Autocompact | 6 of 8 | 28 | 0 of 2 |
| Simple observation masking | 8 of 8 | 26 | 0 of 2 |
| **RACE** | **8 of 8** | **11** | **2 of 2** |

<details>
<summary>Setup and limits</summary>

`race_bench` replays scripted sessions through each strategy with the same oracle and each provider's published input, cache read and cache write prices, including the 200k long-context tier. It is deterministic and runs offline, so anyone gets the same numbers: `cargo run -p nexo-race --example race_bench`. It measures the context engine, not a live model: wall time and steps come from the replay, not from real API calls. The live comparisons against other agents are below.

</details>

### vs Claude Code

**40% fewer tokens. Every task completed. Lower cost in every run.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/bench-claude-code-dark.svg">
  <img alt="Index of calls, tokens and cost, 1.00 is best: nexo 1.00, Claude Code 1.47. Calls 126 against 164, tokens 3.65M against 6.04M, cost 2.48 dollars against 3.97 dollars" src="docs/img/bench-claude-code.svg" width="860">
</picture>

<details>
<summary>Setup and limits</summary>

2026-11-10, `claude-sonnet-5-5`, nexo `bf57ed4` (prior engine, before the 2026-11-30 prefix-stable RACE upgrade), 5 tasks, 3 runs each, plan published before the run. nexo completed all of its runs; Claude Code missed one. The sessions were short, so this does not measure eviction against compaction, and the blind vote on page quality was not held. [Plan](docs/bench/PLAN.md), [results](docs/bench/RESULTS.md).

</details>

### vs Codex CLI

**One long session, one run each: nexo solved it with 41% fewer input tokens and no compaction. Codex CLI did not solve it.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/bench-codex-dark.svg">
  <img alt="Long session, nexo against Codex CLI: nexo solved it, Codex CLI did not. Calls 27 against 42, input tokens 3.86M against 6.53M, list price 0.204 dollars against 0.272 dollars" src="docs/img/bench-codex.svg" width="860">
</picture>

<details>
<summary>Setup and limits</summary>

2026-11-10, `gpt-5.6-luna`, nexo `bf57ed4` (prior engine, before the 2026-11-30 prefix-stable RACE upgrade), one session of 10 turns. Codex CLI compacted twice and lost five values the user had given early on. nexo took 27 model calls against 42. One run per tool is a demonstration, not a statistic, and on short tasks the two tie. [Results](docs/bench/CODEX.md).

</details>

### vs four other harnesses

**On the tasks all five solved, nexo needed the least steps, tokens and dollars combined.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/race-dark.svg">
  <img alt="Five harnesses on the tasks all of them solved, leaving out tasks where an agent downloaded the benchmark's own solutions, index of steps, tokens and cost, 1.00 is best. Round A, 5 tasks: nexo 1.05, Codex 1.15, dsh 1.30, Claude Code 1.88, Hermes 2.88. Round B, 131k window, 6 tasks: nexo 1.04, Codex 1.12, Claude Code 1.72, Hermes 1.75, dsh 1.97" src="docs/img/race.svg" width="860">
</picture>

<details>
<summary>Setup and limits</summary>

2026-11-09, `deepseek-flash`, nexo `b99d96c` (prior engine, before the 2026-11-30 prefix-stable RACE upgrade), one attempt per task, 16 Terminal-Bench tasks. The combined index is 1.05 and 1.04, where 1.00 would mean best on all three. nexo is not the lowest in every column: in round A dsh costs less in dollars. Every harness solved 11 to 14 of 16 tasks, a tie within noise, and in round B RACE never acted. Tasks where any agent downloaded the benchmark's own solutions are left out for all. Correction 2026-11-10: the Hermes run of circuit-fibsqrt in round A ended with an error and recorded no usage, so it was counted as zero; its usage is now read from the agent's own log. [Details](docs/results.md#harness-race-2026-11-09).

</details>

<sub>Names and logos belong to their owners and are used only to identify the tools. Measure your own tasks with [`nexo bench`](docs/usage.md#the-benchmark-nexo-bench).</sub>

## How it works

Every call splits cleanly across the provider's prompt-cache breakpoint. Before the breakpoint sits a byte-stable prefix:
system prompt, Project block, your locked first message (`m0`), masked one-line stubs for old tool results, and verbatim user and assistant prose.
After the breakpoint sits a single ephemeral tail rebuilt for this step: active files, `[CONFLICT]` flags when a tool disagrees with you,
open failures from the current turn, and verbatim lines pulled from hidden history. Resuming a session replays the exact same view, byte for byte.

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/img/flow-dark.svg">
  <img alt="Where RACE sits: full history stays on disk; RACE squeezes logs at birth, masks old tool output into recallable stubs while keeping m0 and prose untouched, gates prefix rewrites by provider cache math and the 200k long-context tier, maintains working state for files, facts, conflicts and failures, and places persistent TurnEvidence in a single ephemeral tail after the cache breakpoint" src="docs/img/flow.svg" width="900">
</picture>
</p>

Engine and every setting: [`docs/how-it-works.md`](docs/how-it-works.md). What the marks on each tool card mean: [reading the screen](docs/how-it-works.md#reading-the-screen-the-mark-on-each-tool-card). Diagrams: [`docs/race.md`](docs/race.md). Policy `compact` exists if you prefer it.

## What else it does

![nexo in the terminal: the diff of the two edits, the reply with a table of the two bugs, and the steps, tokens, cache hit and cost line](docs/img/tui-session.png)


- Tools: read, write, edit, bash, glob, grep, ls, web search and fetch, to-do list, language-server diagnostics. `read` returns at most 64,000 characters per call.
- Diffs before every write, permission rules, plan mode, undo and rewind, sub-agents, background jobs, hooks, [MCP servers](nexo/docs/MCP.md), [plugins](nexo/docs/PLUGINS.md), [worktrees](nexo/docs/WORKTREES.md), images, `/goal`, a side panel (`Ctrl+B`).
- Saves your rules: tell it how you work and its `note` tool writes them to your global or project instructions file.

Every feature with the test that checks it: [`nexo/FEATURES.md`](nexo/FEATURES.md). Full guide: [`nexo/README.md`](nexo/README.md).

## Extend it, box it, run it anywhere

| What | Try it | Docs |
| --- | --- | --- |
| Plugins. Claude Code plugins load in nexo and the other way round; a plugin bundles commands, agents, skills, hooks and MCP servers. Marketplaces are a git repository or folder. | `nexo plugin marketplace add <git-url>` then `nexo plugin install name@marketplace` | [PLUGINS](nexo/docs/PLUGINS.md) |
| MCP: the server's tools, resources and prompts (prompts become `/mcp__server__prompt`). Local over stdio, remote over HTTP with OAuth login. | `nexo mcp add files npx -y @modelcontextprotocol/server-filesystem .` | [MCP](nexo/docs/MCP.md) |
| Hooks: a shell command at a point of the loop, which can block a tool call. | `[[hooks]]` with `event = "pre_tool"` in `config.toml` | [HOOKS](nexo/docs/HOOKS.md) |
| Language servers: after an edit the `diagnostics` tool asks the file's server (rust-analyzer, pyright, gopls, clangd and others). | automatic when the server is installed | [nexo/README](nexo/README.md) |
| Worktrees: a session or sub-agent gets its own checkout and branch `nexo/<name>`; kept if it changed. | `nexo -w fix-login`, `nexo worktree list` | [WORKTREES](nexo/docs/WORKTREES.md) |
| Lanes: named sessions that run in the background on a clock, each with its folder, model, mode and daily spend cap. | `nexo team add DOCS --dir . --routine "Check the open issues." --every 1h`, then `nexo team start` | [TEAM](nexo/docs/TEAM.md) |
| Sub-agents: `explore`, `research`, `general` and `lead`. `lead` splits a big job into parts, runs up to 4 workers at once, checks each report with its own command and never edits itself. The `work` tool plans multi-part runs as a graph kept on disk. | ask for a big job in several parts | [work](nexo/docs/work.md) |
| Sandbox for `bash`: the OS stops writes outside the project and network use (Landlock or bwrap on Linux, `sandbox-exec` on macOS; none on Windows yet). It still reads the whole disk, including keys, and can write inside the project, `.git/hooks` too. | `nexo --sandbox workspace-write` | [SANDBOX](nexo/docs/SANDBOX.md) |
| Managed policy: an administrator's `managed.toml` pins deny rules, a minimum sandbox, and allowed providers, models, MCP servers and extensions. Users and projects cannot loosen it. | `/etc/nexo/managed.toml` on Linux | [MANAGED-POLICY](nexo/docs/MANAGED-POLICY.md) |
| Your browser: the `browser` tool drives the Chrome, Edge or Brave you are signed in to, through an extension. `nexo api call --via-browser` sends a request from that session. | `/chrome` in nexo, then `s` | [nexo/README](nexo/README.md#your-own-browser), [api](nexo/docs/api.md) |
| nexo api: turn a HAR capture into a map of a site's API, then describe, call, watch and check it. | `nexo api analyze cap.har --save map.json` | [api](docs/api.md) |
| Editors over the Agent Client Protocol: Zed, JetBrains, Neovim. | `"command": "nexo", "args": ["acp"]` in Zed's `agent_servers` | [ACP](nexo/docs/ACP.md) |
| GitHub Action: `review` a pull request, answer `@nexo` comments, or run a `prompt`. A GitLab template is included. | `uses: Locotir/nexo@main` with `mode: review` | [CI](docs/CI.md), [`examples/github`](examples/github) |
| Compiled programs: see nexo RE below. | `nexo re overview ./app` | [re](docs/re.md) |

## nexo RE

**See inside any compiled program. Ask in plain words: nexo reads it, runs it and explains it.**

Nothing else to install. The disassembler, decompiler and debugger are built into nexo.

| Ask nexo | What it does |
| --- | --- |
| *"What does this program do?"* | Reads it without running it: functions, imports, strings, readable code |
| *"Why does it crash here?"* | Runs it under its own debugger and stops where you ask |
| *"What changed in the new version?"* | Compares two builds, function by function |
| *"Try this fix without rebuilding"* | Patches a copy, never your original |

<sub>Windows, Linux and macOS programs (PE, ELF, Mach-O) and WebAssembly. Debugger on Linux and Windows x86-64.</sub>

```sh
nexo re overview ./app    # what's inside, and what to ask next
nexo re run ./app         # debug it, step by step
```

Changes only with your OK, and only on your own programs. Other agents can use the same kit with `nexo re --mcp`.
Every command: [`docs/re.md`](docs/re.md).
Websites: [`docs/api.md`](docs/api.md) turns a HAR capture into a map of a site's API that you or an agent can call, watch and check.

## Providers

Bring your own key. Built in: Anthropic, OpenAI, Google Gemini, DeepSeek, xAI, Groq, Mistral, OpenRouter, Together,
Fireworks, Cerebras, Moonshot, Qwen, Zhipu, MiniMax, and local servers (Ollama, LM Studio, vLLM, llama.cpp). A built-in directory of 218 providers (a snapshot of [models.dev](https://models.dev))
works offline with only the key set, and any OpenAI- or Anthropic-compatible endpoint works. `nexo auth login copilot`,
`codex` or `xai` sign in with a subscription; check the vendor's terms first. Data goes only to the provider you pick and to
tools the agent uses; sessions in `~/.nexo/sessions/` hold what passed through, so treat them like credentials.

## Support

nexo is free and licensed under Apache 2.0. [![Support nexo on PayPal](https://img.shields.io/badge/PayPal-support%20nexo-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://www.paypal.me/locotir)

Issues and pull requests are welcome: see [CONTRIBUTING.md](.github/CONTRIBUTING.md). Report security problems privately as [SECURITY.md](.github/SECURITY.md) explains.

## License

[Apache 2.0](LICENSE). nexo is an independent project, not affiliated with or endorsed by Anthropic, OpenAI,
Google, DeepSeek or any other provider. Product names are trademarks of their owners.

Each release carries `LICENSE` and `THIRD-PARTY-NOTICES.txt` (the licences of the packages nexo is built from).

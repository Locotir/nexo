# Installing and using nexo

## Install

**Linux and macOS** (Apple silicon and Intel; downloads the ready-built file, checked against its SHA-256, to `~/.local/bin`):

```sh
curl -fsSL https://raw.githubusercontent.com/Locotir/nexo/main/install.sh | sh
```

**Arch Linux (AUR)**: install [`nexo-bin`](https://aur.archlinux.org/packages/nexo-bin) with an AUR helper, for example `yay -S nexo-bin`. The package installs once: the first run of `nexo` installs it for your user in `~/.local/bin` with `install.sh`, and `nexo update` updates it from then on.

**Windows** (PowerShell, to `%LOCALAPPDATA%\Programs\nexo`):

```powershell
irm https://raw.githubusercontent.com/Locotir/nexo/main/install.ps1 | iex
```

On macOS the file is signed ad hoc and fetched with `curl`, so Gatekeeper stays quiet. If you download it in a browser instead, clear the quarantine mark first:
`xattr -d com.apple.quarantine ./nexo-macos-aarch64 && chmod +x ./nexo-macos-aarch64` (use `nexo-macos-x86_64` on an Intel Mac).
From source on any system, with Rust 1.89 or newer: `cargo install --locked --git https://github.com/Locotir/nexo nexo-cli`.
Package managers ([releases](https://github.com/Locotir/nexo/releases)): `brew tap Locotir/nexo https://github.com/Locotir/nexo && brew install nexo`,
`scoop bucket add nexo https://github.com/Locotir/nexo && scoop install nexo`, or `cargo binstall --git https://github.com/Locotir/nexo nexo-cli`.
See [installer checks](../.github/workflows/install.yml) for platform coverage.

nexo checks for a newer release in the background; `nexo update` installs it. Turn the check off with
`[ui] update_check = false` or `NEXO_NO_UPDATE_CHECK=1`.

### Uninstall

For the shell installer, remove `~/.local/bin/nexo` (or `nexo` in `NEXO_INSTALL_DIR`) and remove the lines marked `# nexo` from your shell startup files. Remove `~/.config/fish/conf.d/nexo.fish` if the installer created it.
For the Windows installer, remove `%LOCALAPPDATA%\Programs\nexo` (or the folder set by `NEXO_INSTALL_DIR`) and remove that folder from your user PATH in Windows environment settings.
For AUR installs, run `sudo pacman -R nexo-bin`, then remove the per-user copy as for the shell installer. For other package installs, run `brew uninstall nexo`, `scoop uninstall nexo`, or `cargo uninstall nexo-cli`, respectively.
The installers may also install Rust and C/C++ build tools when building from source. Remove those separately if no longer needed.
To remove settings, credentials, sessions and cache, delete `~/.nexo` (`%USERPROFILE%\.nexo` on Windows), and any custom `NEXO_CONFIG_DIR`, `NEXO_DATA_DIR`, `NEXO_CACHE_DIR` or `NEXO_AUTH_FILE` paths. Project `.nexo` folders can contain settings and worktrees; inspect them before removal.

## Network requests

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

<p align="center"><img src="img/demo.svg" width="880" alt="nexo 0.3.0 fixing a failing Rust test in the terminal: welcome banner, word-level diff, permission prompt, Tip callout, checklist, native Mermaid diagram, styled table, and RACE status bar"></p>

<sub>Rendered from the real TUI playing a scripted session (<a href="demo.gif">GIF version</a>): the replies, tool results and figures on screen are sample data.</sub>

The status bar shows context use and cost, and you can click it. The screen stays quiet by default;
`[ui] detail = "full"` brings back every figure and key hint. Each session reopens on its own provider and model.
Pick a policy in `~/.nexo/config.toml`: `[context] policy = "race"` (`auto | plain | compact | race`).
`[ui] tab_progress = "auto" | true | false` shows the turn (and the to-do count) as progress in the terminal tab or taskbar (OSC 9;4; auto: Windows Terminal, WezTerm, Ghostty 1.2+, iTerm2 3.6.6+, ConEmu). Shift+Enter is a new line where the terminal speaks the kitty keyboard protocol.

## What else it does

![nexo 0.3.0 in the terminal (Monokai theme): unfolded thinking, word-level Rust diff, Important callout with live hex swatch, stacked Unicode display math, native bar chart, titled syntax-highlighted Rust block, checklist, and RACE status bar](img/tui-session.png)


- Tools: read, write, edit, bash, glob, grep, ls, web search and fetch, to-do list, language-server diagnostics. `read` returns at most 64,000 characters per call.
- Rich terminal rendering: GFM callouts, native Mermaid diagrams (`flowchart`, `sequenceDiagram`, `stateDiagram`, `pie`), LaTeX-to-Unicode math with stacked fractions, bar charts, live `#RRGGBB` color swatches, titled code fences, checklists, and word-level intra-line diff highlights.
- Diffs before every write, permission rules, plan mode, undo and rewind, sub-agents, background jobs, hooks, [MCP servers](../nexo/docs/MCP.md), [plugins](../nexo/docs/PLUGINS.md), [worktrees](../nexo/docs/WORKTREES.md), images, `/goal`, a side panel (`Ctrl+B`).
- Saves your rules: tell it how you work and its `note` tool writes them to your global or project instructions file.

Every feature with the test that checks it: [`nexo/FEATURES.md`](../nexo/FEATURES.md). Full guide: [`nexo/README.md`](../nexo/README.md).

## Extend it, box it, run it anywhere

| What | Try it | Docs |
| --- | --- | --- |
| Plugins. Claude Code plugins load in nexo and the other way round; a plugin bundles commands, agents, skills, hooks and MCP servers. Marketplaces are a git repository or folder. | `nexo plugin marketplace add <git-url>` then `nexo plugin install name@marketplace` | [PLUGINS](../nexo/docs/PLUGINS.md) |
| MCP: the server's tools, resources and prompts (prompts become `/mcp__server__prompt`). Local over stdio, remote over HTTP with OAuth login. | `nexo mcp add files npx -y @modelcontextprotocol/server-filesystem .` | [MCP](../nexo/docs/MCP.md) |
| Hooks: a shell command at a point of the loop, which can block a tool call. | `[[hooks]]` with `event = "pre_tool"` in `config.toml` | [HOOKS](../nexo/docs/HOOKS.md) |
| Language servers: after an edit the `diagnostics` tool asks the file's server (rust-analyzer, pyright, gopls, clangd and others). | automatic when the server is installed | [nexo/README](../nexo/README.md) |
| Worktrees: a session or sub-agent gets its own checkout and branch `nexo/<name>`; kept if it changed. | `nexo -w fix-login`, `nexo worktree list` | [WORKTREES](../nexo/docs/WORKTREES.md) |
| Lanes: named sessions that run in the background on a clock, each with its folder, model, mode and daily spend cap. | `nexo team add DOCS --dir . --routine "Check the open issues." --every 1h`, then `nexo team start` | [TEAM](../nexo/docs/TEAM.md) |
| Dual-graph coordination: on by default in multi-step work. Links an entity/coverage graph (edited files, verification checks, facts) with an execution frontier graph (hot causal chain, folded settled steps, ruled-out dead ends) in the ephemeral tail so the agent keeps the thread without breaking prompt caches. | automatic (`[agent] coordination_graph = true`) | [nexo/README](../nexo/README.md) |
| Sub-agents: `explore`, `research`, `general` and `lead`. `lead` splits a big job into parts, runs up to 4 workers at once, checks each report with its own command and never edits itself. The `work` tool plans multi-part runs as a graph kept on disk. | ask for a big job in several parts | [work](../nexo/docs/work.md) |
| Managed policy: an administrator's `managed.toml` pins deny rules and allowed providers, models, MCP servers and extensions. Users and projects cannot loosen it. Run nexo inside your own container, VM or OS sandbox if you want process isolation. | `/etc/nexo/managed.toml` on Linux | [MANAGED-POLICY](../nexo/docs/MANAGED-POLICY.md) |
| Your browser: the `browser` tool drives the Chrome, Edge or Brave you are signed in to, through an extension. The `--via-browser` option of `nexo api call` sends a request from that session. | `/chrome` in nexo, then `s` | [nexo/README](../nexo/README.md#your-own-browser), [api](../nexo/docs/api.md) |
| nexo api: turn a HAR capture into a map of a site's API, then describe, call, watch and check it. | `nexo api analyze cap.har --save map.json` | [api](api.md) |
| Editors over the Agent Client Protocol: Zed, JetBrains, Neovim. | `"command": "nexo", "args": ["acp"]` in Zed's `agent_servers` | [ACP](../nexo/docs/ACP.md) |
| GitHub Action: `review` a pull request, answer `@nexo` comments, or run a `prompt`. A GitLab template is included. | `uses: Locotir/nexo@main` with `mode: review` | [CI](CI.md), [`examples/github`](examples/github) |
| Compiled programs: see [nexo RE](re.md). | `nexo re overview ./app` | [re](re.md) |

## Providers

Bring your own key. Built in: Anthropic, OpenAI, Google Gemini, DeepSeek, xAI, Groq, Mistral, OpenRouter, Together,
Fireworks, Cerebras, Moonshot, Qwen, Zhipu, MiniMax, and local servers (Ollama, LM Studio, vLLM, llama.cpp). A built-in directory of 218 providers (a snapshot of [models.dev](https://models.dev))
works offline with only the key set, and any OpenAI- or Anthropic-compatible endpoint works. `nexo auth login copilot`,
`codex` or `xai` sign in with a subscription; check the vendor's terms first. See [network requests](#network-requests) for background activity. Sessions in `~/.nexo/sessions/` hold what passed through, so treat them like credentials.

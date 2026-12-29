<p align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/img/logo-dark.svg"><img src="docs/img/logo.svg" width="200" alt="nexo"></picture></p>

<h1 align="center">Small memory. Big projects.</h1>

**nexo is a coding agent for your terminal. It works with any model provider, and it is made for the hard case: a model on your own computer with a small context window.**

Many agents summarize older work when the window fills up.
nexo keeps the whole history on disk and sends the model only what looks relevant to the next step. The engine that chooses is called RACE.

> **With a 20k window, RACE solved 8 of 8 tasks in 11 steps.** Simple masking also solved 8, but took 25 steps. Sending the whole history solved none.
> This is a scripted replay, not a live model: [see the test](#what-fits-in-20k-tokens).

![nexo 0.3.0 in a scripted session: running tests, fixing two bugs and showing the changes in the terminal](docs/img/hero-tui.png)

## Install

**Linux and macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/Locotir/nexo/main/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/Locotir/nexo/main/install.ps1 | iex
```

[Homebrew, Scoop, AUR and source installs](docs/quick-start.md#install) · [Uninstall](docs/quick-start.md#uninstall) · [CI](https://github.com/Locotir/nexo/actions/workflows/ci.yml)

## Run it with a local model

**First, load a big enough window.** Ollama loads only 4k tokens by default on cards with less than 24 GB.
Stop Ollama if it is running, then start it with 20k:

```sh
OLLAMA_CONTEXT_LENGTH=20000 ollama serve
```

The Ollama app has a slider for this in its settings. `ollama ps` shows the window in use, under `CONTEXT`.
With llama.cpp, start `llama-server` with `-c 20000`. With vLLM, use `--max-model-len 20000`. In LM Studio, set the context length when you load the model.

**Then connect nexo.** Use a model that can call tools. In your project folder, run `nexo` and type `/model`.
Pick the running server and model. nexo makes one real request to test tool calling before you save.

Already know the model ID? Run the matching command instead. Replace `MODEL_ID` with the name your server lists.
The Ollama example assumes you have `qwen3:8b`.

```sh
nexo --provider ollama   --model qwen3:8b  # Ollama, port 11434
nexo --provider lmstudio --model MODEL_ID  # LM Studio, port 1234
nexo --provider llamacpp --model MODEL_ID  # llama.cpp, port 8080
nexo --provider vllm     --model MODEL_ID  # vLLM, port 8000
```

**nexo asks the server for its window.** In `/model`, it checks Ollama's `/api/ps`, llama.cpp's `n_ctx` or vLLM's `max_model_len` when available.
If the server does not say, enter the window you loaded, for example `20000`.
You can also set it in `~/.nexo/config.toml`:

```toml
[providers.ollama.context_window]
"qwen3:8b" = 20000
```

Use the provider and model ID from your command. This only tells nexo the limit: the server decides how much it loads.
Ollama, llama.cpp and LM Studio say which window they have loaded, and nexo uses that one. For vLLM, change the number yourself.
[Server setup](nexo/README.md#setting-up-a-model-model) · [Hosted providers and keys](nexo/docs/SETUP-FOR-AGENTS.md) · [Background network requests](docs/quick-start.md#network-requests)

## What fits in 20k tokens?

Each task needed a detail from earlier in the session, such as a fix for a build error in an old troubleshooting note.
This was a scripted offline replay of context strategies, not a live model or a comparison of products.
The summary in it is a fixed text without the details, not one written by a model.

| Strategy | Tasks solved | Steps |
| --- | ---: | ---: |
| Plain history (37 overflows) | 0 of 8 | 36 |
| Fixed placeholder summary | 6 of 8 | 28 |
| Simple masking | 8 of 8 | 25 |
| **RACE** | **8 of 8** | **11** |

2026-12-27, nexo 0.3.7 (`34429d30`). To reproduce, run `cargo run -p nexo-race --example race_bench` from `nexo/`.

## How RACE works

1. It folds repeated lines in build logs as they arrive.
2. It replaces old tool output with short references instead of summarizing the session.
3. It tracks the files you changed, your instructions and tests that still fail.
4. It brings back relevant lines word for word, so the model can see the original error again.

With RACE, use `/cut` before changing topics or `/compact` to keep the current topic.
Use `recall` to read hidden messages.

RACE is on by default. [How it chooses what to keep](docs/how-it-works.md) · [Diagrams and settings](docs/race.md)

## Live comparisons

These runs used the same hosted model on both sides, not a local model with a 20k window.

- [Claude Code 2.1.354](docs/bench/CLAUDE-CODE.md) vs nexo 0.3.5 (2026-12-26): both solved 15 of 15 runs.
  nexo used fewer tokens in every pair but was **slower on 2 of 3 tasks** by median time.
- [Codex CLI 0.175.0](docs/bench/CODEX.md) vs nexo 0.3.0 (2026-12-10): nexo sent 42.1% fewer input tokens in the long sessions
  but was **slower in both long tests**.
  Both failed the strict Rust checks. On the separate five-task suite, nexo solved 13 of 15 and Codex solved 15 of 15.

[Charts, costs and other comparisons](docs/results.md#benchmark-charts) · [Benchmark your own tasks](docs/usage.md#the-benchmark-nexo-bench)

## What else it does

- Review diffs, set permissions, undo edits and resume a project with `nexo --continue`.
- Run a task from a script with `nexo -p "run the tests"` or [review pull requests in CI](docs/CI.md).
- Split work across sub-agents and [worktrees](nexo/docs/WORKTREES.md), or [schedule recurring tasks](nexo/docs/TEAM.md). Sub-agents need a window above 32k.
- Connect [editors](nexo/docs/ACP.md), [plugins and MCP servers](docs/quick-start.md#extend-it-box-it-run-it-anywhere), inspect [web APIs](docs/api.md) and [debug compiled programs](docs/re.md).

## Documentation

[First run](docs/quick-start.md#first-run) · [Full guide](nexo/README.md) · [Features and tests](nexo/FEATURES.md) · [Build from Rust source](docs/usage.md#build-and-run)

## Support

[Contribute or report an issue](.github/CONTRIBUTING.md) · [Report a security problem privately](.github/SECURITY.md) · [Support nexo on PayPal](https://www.paypal.me/locotir)

## License

[Apache 2.0](LICENSE). nexo is independent and is not affiliated with or endorsed by any model provider.
Product names are trademarks of their owners. Each release includes `LICENSE` and `THIRD-PARTY-NOTICES.txt`.

## Star history

<p align="center">
  <a href="https://www.star-history.com/#Locotir/nexo&Date">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=Locotir/nexo&type=Date&theme=dark">
      <img src="https://api.star-history.com/svg?repos=Locotir/nexo&type=Date" width="720" alt="Chart of the GitHub stars of nexo over time">
    </picture>
  </a>
</p>

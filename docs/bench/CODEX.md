# Benchmark results: nexo against Codex CLI, same model

Run on 2026-12-04 on `gpt-6.1-terra` at `medium` reasoning effort: 21 paired runs (42 runs total) across two 10-turn long tasks (`marathon-pasted` and `marathon-noisy`, 3 pairs each) and the five-task `same5` suite (`V1`, `V2`, `V3`, `L1`, `L2`, 3 pairs each). Arm order alternated on every pair. See [Limits](#limits).

**In short:** across the 6 long-session pairs, nexo sent **44.6 % fewer input tokens** (18.69 M against 33.73 M) and **29.3 % fewer output tokens** at a slightly lower combined list price ($4.78 against $4.87), with zero compactions. On the five-task `same5` suite, nexo solved **15 of 15** runs against **14 of 15** for Codex CLI with fewer total tokens (5.74 M against 5.86 M), while Codex CLI had a lower list price ($0.84 against $1.01), making `same5` a **tie** by the `claude-bench` rule.

## Setup

| | nexo | Codex CLI |
| --- | --- | --- |
| Model | `gpt-6.1-terra`, reasoning effort `medium` | `gpt-6.1-terra`, reasoning effort `medium` |
| Version | commit `5afb02dc` (`0.3.0`) | `0.174.0` |
| Account | the same ChatGPT subscription for both | the same ChatGPT subscription for both |
| Isolation | bubblewrap with empty home, own auth only | bubblewrap with empty home, own auth only |
| Arm order | alternating per pair (`nexo,codex` / `codex,nexo`) | alternating per pair |

The subscription does not bill per token. Across all 21 pairs (42 runs), the account's reported weekly quota moved from 10 % to 14 % used. The dollar columns use published `models.dev` list prices for `gpt-6.1-terra` per million tokens: $1.00 input, $0.05 cached input, $5.00 output (and $2.00 / $0.10 / $7.50 for prompts above 272,000 tokens).

## A. Long session with pasted logs (`marathon-pasted`, 3 pairs)

10 user turns on a small Rust crate with about 865,000 characters of pasted material across the requests. Graded by hidden Rust tests and a final `RELEASE.json` that must repeat values given in the first two turns. Totals across the 3 pairs (6 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Input tokens (cached) | **13,611,512** (10,043,648 · 73.8 %) | 25,984,959 (24,769,920 · 95.3 %) |
| Output tokens | **17,171** | 20,860 |
| Model calls | 115 (mean 38.3) | **103** (mean 34.3) |
| List price | $4.156 (mean $1.385) | **$4.077** (mean $1.359) |
| Wall time | **577.3 s** (mean 192.4 s) | 620.5 s (mean 206.8 s) |
| Compactions | 0 | 0 |
| Strict Rust grader | 0 of 3 | 0 of 3 |
| Complete `RELEASE.json` | **3 of 3** | 0 of 3 |

Per-pair list price: pair 1 nexo $1.258 vs Codex CLI $1.491; pair 2 $1.369 vs $1.183; pair 3 $1.529 vs $1.403.

nexo cut input tokens by **47.6 %** and finished 7.0 % faster, while list prices were within 1.9 % (RACE's two epoch cuts lowered cache reuse from 95.3 % to 73.8 %, offsetting the smaller prompt at a 5 % cache-read rate). Unlike the earlier `gpt-5.6-luna` run below, `gpt-6.1-terra`'s larger window kept Codex CLI from compacting, so both harnesses kept the five early-turn values in `RELEASE.json`. nexo also listed all five original failing test names in 3 of 3 runs, while Codex CLI listed only the first two in 3 of 3 runs. Both harnesses failed the strict hidden Rust checks in all 3 pairs on the same model errors: editing `tests/report.rs` (2 of 3 runs each) and `bulk_price` logic (1 of 3 each).

## B. Long session with noisy tool output (`marathon-noisy`, 3 pairs)

10 user turns on the same Rust crate with verbose command and test outputs instead of large user pastes. Totals across the 3 pairs (6 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Input tokens (cached) | **5,077,810** (4,759,424 · 93.7 %) | 7,748,905 (7,440,768 · 96.0 %) |
| Output tokens | **13,481** | 22,488 |
| Model calls | 158 (mean 52.7) | **123** (mean 41.0) |
| List price | **$0.624** (mean $0.208) | $0.793 (mean $0.264) |
| Wall time | 834.7 s (mean 278.2 s) | **646.7 s** (mean 215.6 s) |
| Compactions | 0 | 0 |
| Strict Rust grader | 0 of 3 | 0 of 3 |
| Complete `RELEASE.json` | **3 of 3** | 1 of 3 |

Per-pair list price: pair 1 nexo $0.221 vs Codex CLI $0.213; pair 2 $0.179 vs $0.260; pair 3 $0.223 vs $0.319.

Here nexo kept a 93.7 % cache hit rate while cutting input tokens by **34.5 %**, output tokens by **40.1 %**, and list price by **21.3 %** (cheaper in 2 of 3 pairs). Both harnesses again tripped on the same `gpt-6.1-terra` (`medium`) Rust grader errors (`bulk_price` in nexo 3/3; `tests/report.rs` in Codex CLI 2/3 and `bulk_price` 1/3).

Combining all 6 long-session pairs (12 runs): nexo sent **18.69 M** input tokens against **33.73 M** (**44.6 % fewer**), wrote **30.7 k** output tokens against **43.3 k** (**29.3 % fewer**), and came in slightly cheaper at list price (**$4.78** against **$4.87**).

## C. Five-task suite (`same5`: V1, V2, V3, L1, L2; 3 pairs each)

The same five tasks used against Claude Code ([`PLAN.md`](PLAN.md)): three one-shot visual page tasks (`V1`, `V2`, `V3`) and two multi-turn coding tasks (`L1`, 8 turns; `L2`, 6 turns). Master seed SHA-256: `d17b083cc511947a7f02642e2f9300e4161ac8670d207b41c09458232d469935`.

Totals across all 15 pairs (30 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Solved | **15 of 15** (100 %) | 14 of 15 (93.3 %) |
| Model calls | 247 | **218** |
| Total tokens (prompt + output) | **5,737,880** | 5,861,330 |
| Input tokens (cached) | 5,685,956 (91.4 %) | 5,787,790 (96.7 %) |
| List price | $1.008 | **$0.839** |

Per-task breakdown (totals over 3 pairs each):

| Task | Solved (nexo / Codex) | Calls (nexo / Codex) | Total tokens (nexo / Codex) | List price (nexo / Codex) |
| --- | --- | --- | --- | --- |
| `V1` | 3/3 vs 3/3 | 8 vs 6 | 81,997 vs 97,337 | $0.072 vs $0.039 |
| `V2` | 3/3 vs 3/3 | 7 vs 6 | 76,864 vs 104,340 | $0.062 vs $0.055 |
| `V3` | 3/3 vs 3/3 | 6 vs 10 | 81,967 vs 157,888 | $0.074 vs $0.045 |
| `L1` | **3/3** vs 2/3 | 142 vs 110 | 3,851,702 vs 3,378,749 | $0.499 vs $0.454 |
| `L2` | 3/3 vs 3/3 | 84 vs 86 | 1,645,350 vs 2,123,016 | $0.302 vs $0.248 |

Codex CLI's one failure was `L1` pair 3 (69 of 73 hidden checks passed). On the short visual tasks (`V1–V3`, 9 pairs), nexo used **33.0 % fewer tokens** (240,828 against 359,565) and fewer calls (21 against 22), while Codex CLI had lower list price ($0.138 against $0.208) because its fixed system prompt hit server-side prompt cache across separate runs (95.0 % cached vs 51.3 %).

Index by the `claude-bench` rule (`score.py`, 1.00 is best): nexo **1.191** (calls 1.156, tokens 1.030, list price 1.387) against Codex CLI **1.149** (calls 1.114, tokens 1.332, list price 1.000). Codex CLI was cheaper in 13 of 15 pairs, but the combined index gap is 1.04 (below the 1.20 bar), so the verdict on `same5` is a **tie**.

## D. Earlier run on `gpt-5.6-luna` (2026-11-10)

For comparison, the earlier single-pair run on `gpt-5.6-luna` (`medium` effort, Codex CLI `0.167.0`, prior nexo engine `7cd8f27` / `bf57ed4`, list prices $0.20 / $0.02 / $1.20) hit Codex CLI's compaction threshold on `marathon-pasted`:

| Task (1 pair each) | Solved (nexo / Codex) | Calls (nexo / Codex) | Input tokens (nexo / Codex) | List price (nexo / Codex) | Compactions |
| --- | --- | --- | --- | --- | --- |
| `marathon-pasted` | **yes** vs no | 27 vs 42 | 3,859,462 vs 6,533,932 | $0.204 vs $0.272 | 0 vs 2 |
| `marathon-noisy` | **yes** vs no | 33 vs 38 | 2,823,025 vs 3,672,795 | $0.123 vs $0.118 | 0 vs 0 |

In that `gpt-5.6-luna` run, Codex CLI compacted twice on `marathon-pasted`, lost five early-turn values (`codename`, `build`, `maintainer`, `ci_run`, `ci_job`), and asked the user for them instead of writing `RELEASE.json`.

## Reading it

- Across all 21 pairs (42 runs) on `gpt-6.1-terra` (`medium`), nexo sent **38.3 % fewer input tokens** (24.38 M against 39.52 M) and **29.4 % fewer output tokens** (82.6 k against 116.9 k) at essentially equal total list price ($5.79 against $5.71).
- On the long sessions where context grows large, nexo cut input tokens by **47.6 %** (`marathon-pasted`) and **34.5 %** (`marathon-noisy`, **21.3 %** lower list price).
- On `same5`, nexo solved **15 of 15** tasks against **14 of 15** for Codex CLI with fewer tokens, while Codex CLI had lower list price due to higher prompt-cache reuse on short runs; by the stated rule, `same5` is a **tie**.
- On `gpt-6.1-terra` (`medium`), both harnesses failed the strict hidden Rust checks on `marathon-pasted` and `marathon-noisy` for the same model-side mistakes (`tests/report.rs` edits and `bulk_price`), showing where model capability rather than context loss was the bottleneck.

## Limits

- The author of nexo wrote the tasks and the checks. `marathon-pasted` is built to test large-context retention and masking; tasks that fit comfortably in a small window do not exercise RACE eviction.
- List prices are from `models.dev`. Neither tool was billed per token; both ran on the same ChatGPT subscription.
- On `V1–V3`, Codex CLI benefited from cross-run server-side prompt caching of its fixed system prompt, lowering its list price even when nexo sent fewer total tokens.
- Codex CLI's call count comes from its event log (`codex.rollout.jsonl` and turn transcripts).
- The hidden checks do not cover everything the prompts allow. A solved run is not a perfect run.

nexo is an independent project. It is not affiliated with or endorsed by OpenAI.

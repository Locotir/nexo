# Benchmark results: nexo against Codex CLI, same model

Run on 2026-12-10 on `gpt-6.1-terra` at `medium` reasoning effort: 21 paired runs (42 runs total) across two 10-turn long tasks (`marathon-pasted` and `marathon-noisy`, 3 pairs each) and the five-task `same5` suite (`V1`, `V2`, `V3`, `L1`, `L2`, 3 pairs each). Arm order alternated on every pair. See [Limits](#limits).

**In short:** across the 6 long-session pairs, nexo sent **42.1 % fewer input tokens** (18.61 M against 32.14 M) and **26.4 % fewer output tokens**, cost **8.6 % less at list price** ($4.31 against $4.72, cheaper in 4 of 6 pairs), kept peak prompt size under 206 k (against 417 k for Codex CLI), and produced a **complete `RELEASE.json` in 6 of 6 runs against 0 of 6** for Codex CLI, with zero compactions. Across all 21 pairs combined, nexo sent **33.4 % fewer input tokens** (25.18 M against 37.81 M) at a **2.5 % lower total list price** ($5.44 against $5.57). On `same5`, nexo solved **13 of 15** against **15 of 15** for Codex CLI (`L1` 1 of 3 against 3 of 3; see [Section C](#c-five-task-suite-same5-v1-v2-v3-l1-l2-3-pairs-each)), while leading on the four tasks both arms solved (`V1–V3`, `L2`: combined index **1.042** against **1.187**; `same5` verdict: **tie** by the `claude-bench` rule).

## Setup

| | nexo | Codex CLI |
| --- | --- | --- |
| Model | `gpt-6.1-terra`, reasoning effort `medium` | `gpt-6.1-terra`, reasoning effort `medium` |
| Version | commit `bb51ec05` (`0.3.0`) | `0.175.0` |
| Account | the same ChatGPT subscription for both | the same ChatGPT subscription for both |
| Isolation | bubblewrap with empty home, own auth only | bubblewrap with empty home, own auth only |
| Arm order | alternating per pair (`nexo,codex` / `codex,nexo`) | alternating per pair |

The subscription does not bill per token. Across all 21 pairs (42 runs), the account's reported weekly quota moved from 50 % to 53 % used. The dollar columns use published `models.dev` list prices for `gpt-6.1-terra` per million tokens: $1.00 input, $0.05 cached input, $5.00 output (and $2.00 / $0.10 / $7.50 for prompts above 272,000 tokens).

## A. Long session with pasted logs (`marathon-pasted`, 3 pairs)

10 user turns on a small Rust crate with about 865,000 characters of pasted material across the requests. Graded by hidden Rust tests and a final `RELEASE.json` that must repeat values given in the first two turns. Totals across the 3 pairs (6 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Input tokens (cached) | **12,575,978** (9,542,656 · 75.9 %) | 24,261,208 (23,051,520 · 95.0 %) |
| Peak single-request prompt | **205,353** | 416,918 |
| Output tokens | **16,119** | 19,720 |
| Model calls | 112 (mean 37.3) | **103** (mean 34.3) |
| List price | **$3.591** (mean $1.197) | $3.898 (mean $1.299) |
| Wall time | 627.5 s (mean 209.2 s) | **551.9 s** (mean 184.0 s) |
| Compactions | 0 | 0 |
| Strict Rust grader | 0 of 3 | 0 of 3 |
| Complete `RELEASE.json` | **3 of 3** | 0 of 3 |

Per-pair list price: pair 1 nexo $1.213 vs Codex CLI $1.233; pair 2 $1.067 vs $1.470; pair 3 $1.311 vs $1.195.

nexo cut input tokens by **48.2 %**, kept its largest request at **205.4 k** (never crossing the 272 k 2x price tier, whereas Codex CLI peaked at **416.9 k**), and came in **7.9 % cheaper at list price** (cheaper in 2 of 3 pairs). nexo listed all five original failing test names in `RELEASE.json` in 3 of 3 runs, while Codex CLI omitted three of the five in 3 of 3 runs. Both harnesses failed the strict hidden Rust checks in all 3 pairs on model-side errors (nexo: `bulk_price`, `tests/report.rs` edit, and `hidden_restock_plan` compile error; Codex CLI: incomplete `RELEASE.json` in 2 of 3 and `tests/report.rs` edit in 1 of 3).

## B. Long session with noisy tool output (`marathon-noisy`, 3 pairs)

10 user turns on the same Rust crate with verbose command and test outputs instead of large user pastes. Totals across the 3 pairs (6 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Input tokens (cached) | **6,038,548** (5,682,944 · 94.1 %) | 7,882,572 (7,561,216 · 95.9 %) |
| Peak single-request prompt | **65,899** | 95,438 |
| Output tokens | **16,647** | 24,791 |
| Model calls | 164 (mean 54.7) | **125** (mean 41.7) |
| List price | **$0.723** (mean $0.241) | $0.823 (mean $0.274) |
| Wall time | 796.1 s (mean 265.4 s) | **685.6 s** (mean 228.5 s) |
| Compactions | 0 | 0 |
| Strict Rust grader | 0 of 3 | 0 of 3 |
| Complete `RELEASE.json` | **3 of 3** | 0 of 3 |

Per-pair list price: pair 1 nexo $0.219 vs Codex CLI $0.249; pair 2 $0.286 vs $0.249; pair 3 $0.217 vs $0.325.

Here nexo kept a 94.1 % cache hit rate while cutting input tokens by **23.4 %**, output tokens by **32.8 %**, peak prompt size by **31.0 %**, and list price by **12.2 %** (cheaper in 2 of 3 pairs), and again produced a complete `RELEASE.json` in 3 of 3 runs against 0 of 3 for Codex CLI. Both harnesses failed the strict hidden Rust grader on `gpt-6.1-terra` (`medium`) errors (`bulk_price` in nexo 3/3; `tests/report.rs` edits in Codex CLI 3/3).

Combining all 6 long-session pairs (12 runs): nexo sent **18.61 M** input tokens against **32.14 M** (**42.1 % fewer**), wrote **32.8 k** output tokens against **44.5 k** (**26.4 % fewer**), cost **8.6 % less at list price** (**$4.31** against **$4.72**, cheaper in 4 of 6 pairs), and completed `RELEASE.json` in **6 of 6** runs against **0 of 6**.

## C. Five-task suite (`same5`: V1, V2, V3, L1, L2; 3 pairs each)

The same five tasks used against Claude Code ([`PLAN.md`](PLAN.md)): three one-shot visual page tasks (`V1`, `V2`, `V3`) and two multi-turn coding tasks (`L1`, 8 turns; `L2`, 6 turns). Master seed SHA-256: `d17b083cc511947a7f02642e2f9300e4161ac8670d207b41c09458232d469935`.

Totals across all 15 pairs (30 runs):

| | nexo | Codex CLI |
| --- | --- | --- |
| Solved | 13 of 15 (86.7 %) | **15 of 15** (100 %) |
| Model calls | 240 | **213** |
| Total tokens (prompt + output) | 6,621,582 | **5,741,878** |
| Input tokens (cached) | 6,566,276 (91.7 %) | **5,670,251** (96.1 %) |
| List price | $1.122 | **$0.852** |

Per-task breakdown (totals over 3 pairs each):

| Task | Solved (nexo / Codex) | Calls (nexo / Codex) | Total tokens (nexo / Codex) | List price (nexo / Codex) |
| --- | --- | --- | --- | --- |
| `V1` | 3/3 vs 3/3 | 6 vs 6 | **65,794** vs 99,165 | $0.060 vs **$0.045** |
| `V2` | 3/3 vs 3/3 | 7 vs 6 | **78,423** vs 104,532 | **$0.054** vs $0.058 |
| `V3` | 3/3 vs 3/3 | **9** vs 10 | **129,229** vs 157,052 | $0.058 vs **$0.051** |
| `L1` | 1/3 vs **3/3** | 151 vs **105** | 4,939,841 vs **3,235,562** | $0.708 vs **$0.453** |
| `L2` | 3/3 vs 3/3 | **67** vs 86 | **1,408,295** vs 2,145,567 | **$0.242** vs $0.245 |

On the four tasks both arms solved in >= 2/3 of runs (`V1`, `V2`, `V3`, `L2`, 12/12 each), nexo led on calls and tokens: across `V1–V3` (9 pairs), nexo used **24.2 % fewer total tokens** (273,446 against 360,749) in equal calls (22 against 22); on `L2` (6 turns, 3 pairs), nexo solved 3/3 with **22.1 % fewer calls** (67 against 86), **34.4 % fewer total tokens** (1.41 M against 2.15 M), and lower list price ($0.242 against $0.245).

nexo's two failures were both on `L1` (58/73 on pair 1 and 69/73 on pair 3), where RACE remained idle (`16k` tokens): inspecting the transcripts showed the cause was the Dec 9 system-prompt change (`6ce0f5d4` / `788d7fdf`), which caused the model to stop on turn 5 of pair 1 to ask a clarifying question instead of implementing `price` / `report --at`, and to spawn 8+ subagents on a two-file Python script in pair 3 (63 calls, 2.08 M tokens).

Index by the `claude-bench` rule (`score.py`, 1.00 is best, counted tasks `V1, V2, V3, L2`): nexo **1.042** (calls 1.000, tokens 1.000, list price 1.125) against Codex CLI **1.187** (calls 1.087, tokens 1.423, list price 1.050). Codex CLI was cheaper in 11 of 15 pairs and the index gap is 1.14 (below the 1.20 bar), so the verdict on `same5` is a **tie**.

## D. Earlier run on `gpt-5.6-luna` (2026-11-10)

For comparison, the earlier single-pair run on `gpt-5.6-luna` (`medium` effort, Codex CLI `0.167.0`, prior nexo engine `7cd8f27` / `bf57ed4`, list prices $0.20 / $0.02 / $1.20) hit Codex CLI's compaction threshold on `marathon-pasted`:

| Task (1 pair each) | Solved (nexo / Codex) | Calls (nexo / Codex) | Input tokens (nexo / Codex) | List price (nexo / Codex) | Compactions |
| --- | --- | --- | --- | --- | --- |
| `marathon-pasted` | **yes** vs no | 27 vs 42 | 3,859,462 vs 6,533,932 | $0.204 vs $0.272 | 0 vs 2 |
| `marathon-noisy` | **yes** vs no | 33 vs 38 | 2,823,025 vs 3,672,795 | $0.123 vs $0.118 | 0 vs 0 |

In that `gpt-5.6-luna` run, Codex CLI compacted twice on `marathon-pasted`, lost five early-turn values (`codename`, `build`, `maintainer`, `ci_run`, `ci_job`), and asked the user for them instead of writing `RELEASE.json`.

## Reading it

- Across all 21 pairs (42 runs) on `gpt-6.1-terra` (`medium`), nexo sent **33.4 % fewer input tokens** (25.18 M against 37.81 M), wrote **24.2 % fewer output tokens** (88.1 k against 116.1 k), and cost **2.5 % less at total list price** ($5.44 against $5.57).
- On the 6 long-session pairs where context grows large, nexo cut input tokens by **42.1 %** (**48.2 %** on `marathon-pasted`, **23.4 %** on `marathon-noisy`), cut combined list price by **8.6 %** ($4.31 against $4.72, cheaper in 4 of 6 pairs), kept peak prompt size below the 272 k long-context tier (205 k against 417 k), and retained a complete `RELEASE.json` in **6 of 6** runs against **0 of 6** for Codex CLI.
- On `same5`, nexo led across the four counted tasks (`V1–V3`, `L2`, index **1.042** against **1.187**; **-22 %** calls and **-34 %** tokens on `L2`), while Codex CLI solved **15 of 15** against **13 of 15** (`L1` 3/3 against 1/3 due to nexo's Dec 9 prompt over-asking / over-delegating); by the stated rule, `same5` is a **tie**.
- On `gpt-6.1-terra` (`medium`), both harnesses still failed the strict hidden Rust checks on `marathon-pasted` and `marathon-noisy` for model-side code errors (`bulk_price`, `tests/report.rs` edits, or incomplete `RELEASE.json`).

## Limits

- The author of nexo wrote the tasks and the checks. `marathon-pasted` is built to test large-context retention and masking; tasks that fit comfortably in a small window do not exercise RACE eviction.
- List prices are from `models.dev`. Neither tool was billed per token; both ran on the same ChatGPT subscription (weekly quota 50 % to 53 %).
- On `V1–V3`, Codex CLI benefited from cross-run server-side prompt caching of its fixed system prompt, lowering its list price even when nexo sent fewer total tokens.
- Codex CLI's call count comes from its event log (`codex.rollout.jsonl` and turn transcripts).
- The hidden checks do not cover everything the prompts allow. A solved run is not a perfect run.

nexo is an independent project. It is not affiliated with or endorsed by OpenAI.

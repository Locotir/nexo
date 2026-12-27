# How RACE works


nexo keeps the whole conversation; RACE decides the **view**, what the next model call is sent.
Each message is processed once, when it arrives, and nothing is recomputed per call. The code is in
`nexo/crates/nexo-race` (`engine.rs` and `engine/` the view, `goal.rs` the threads, `ledger.rs` the ledger,
`mechanical/` the squeeze), and its learned weights ship in `nexo-race/data/model.json`. The
principles it keeps, in short: it is never switched off; no sawtooth and no lossy summary; every fact the
call needs goes into the call; the cache prefix is stable; the view may inflate up to about 99 % of the
window for a call that needs it (ceiling 95 %); not forgetting ranks above cost. Details and the code
paths are in [`race.md`](race.md).

- **Squeeze at birth** (`birth=squeeze`). The output of a process (a command, an unknown tool) is squeezed
  mechanically the moment it arrives, so the squeeze never breaks the cache later: ANSI codes and progress
  bars removed, identical or same-pattern lines and repeated blocks collapsed into a count, path listings
  grouped by directory and grep results by file (both lossless), very long lines cut. What the read and
  search tools return (a file, a listing, matches) is the material itself and stays as it came: a repeated
  line there is content (an unrolled loop, a row of a table), and in a measured run folded repeats in an
  assembly file cost the answers that depended on them. On real output: `find` −60%, `grep -rn` −45%,
  `ls -la /usr/bin` −94%, `dpkg -l` −90%, `ps aux` −26%.
- **Epochs** (`epoch=1`, with `target=10000`). The view is rewritten only at an epoch. Between two the
  view only grows at its end, so the provider's cache holds all of it but the newest request. An epoch
  comes when keeping the view's growth costs more than sending a new prefix once, or when the view
  reaches the ceiling (below). At an epoch everything that waited happens in one batch: answered requests
  close, dead outputs leave, the view is cut to the target. A new message from the person does not start
  an epoch. See [`race.md`](race.md) for the rule and a diagram.
- **The cost rule** (`fire_point` in `engine/window.rs`). Keeping a token costs `ρ` of an uncached token
  on every later call (`ρ` is the provider's cache price over its input price when the host gave it, else
  `ratio=0.1`). A rewrite that lands on `L` tokens sends that prefix uncached once, at
  `margin × L × (1 − ρ)`, `margin=2.25`. It starts when the extra tokens times `ρ` times the calls still to
  come (`ahead=0.25` of the calls so far, at least 4) exceed that. Past 100k tokens each token also costs
  0.05 of an uncached token per call, a heuristic for the quality a long context loses. The rewrite lands
  on `target`, the oldest results the agent is not working from first.
- **The ceiling.** A view never passes 95 % of the model's window (the host gives the window less the reply,
  scaled by the token ratio learned from the provider). Past it the oldest sticky results leave too, as
  pointers, down to 90 % of the ceiling. Without a known window `hard` is the ceiling (0: none).
- **The EOQ cap** (`eoq=16000`). A rewrite sends the `K` tokens that stay anew; between rewrites the view
  grows by `g` tokens per call and each call re-reads it at `ρ`. The cost per call is least at
  `Q* = √(2(1 − ρ)K g/ρ)`, the economic order quantity, and the cap is `K + Q*`. With a `target` the cost
  rule above decides instead, unless the first message and the protected tail alone do not fit the target:
  then this cap prices the cut.
- **Threads and cards.** A turn is a request of the person and the agent's work on it. A new request
  joins the thread of the earlier turn it most likely draws on, `p(n → j) = σ(f)` from shared words and
  names, recency and the request's length, if that reaches `link` (0.5); otherwise it opens a thread. With
  `epoch=0` the view is the anchor, the active thread's turns and one frozen card per other thread (what
  was asked, done and changed), the split being a priced decision. With the default `epoch=1` no split is
  made and no card is built.
- **Closing by need** (`close=2`, `rent_close` in `engine/idle.rs`). At an epoch, the answered request
  keeps its request and its reply; each tool step made for it (a call and its output)
  is weighed on its own. Keeping a step costs rent, `ρ × its tokens` on every call to the horizon
  (`ahead=0.25` times the calls so far, at least 4). Against that stands what the step is worth: the chance
  a later reply still draws on it, times the price of the call that would bring it back. A step worth more
  than its rent stays; the others leave in one batch, the cut priced as in the cost rule. The chance comes
  from the need predictor in `data/model.json`: five logistic heads, one per horizon (used again within
  1, 4, 16 or 64 calls, or ever), over 43 features of the step's output (its size, age, how many of its
  words no later output holds, whether the same file or program was read or run again and how that went,
  whether the request names it, whether its thread is active). What a step came to be used for is traced
  lexically in hindsight (a reply that repeats one of its distinctive words). Figures in
  [`results.md`](results.md#the-need-predictor-and-the-hindsight-floor). The line that names the steps
  that left (`shut_lines` in `engine/steps.rs`) keeps what the agent said with those calls, each up to
  160 characters, so the agent still sees what it already told and does not say it again.
- **Standing facts and the index** (`standing.rs`, `index.rs`, `facts.rs`). Two things go in the tail of
  the last message, built again for each call, so the cached prefix is not touched. The standing facts are
  lines of the session that override a default (a port, a path, a folder not to touch), kept by the words and
  paths they govern and shown as `Standing:` lines when an action supposes the default. By default, the index uses rare keys in the request and in matching lines to find related
  historical evidence. When space permits, the tail quotes lines not already shown whole, with the original
  message, block and line number. A tool result names its call only when the IDs pair unambiguously. These
  are historical quotes, not new instructions or proof that a value is still current. The relational index
  samples long requests at the start, middle and end; it indexes a bounded prefix and, for eligible inputs
  up to 4 MiB, a bounded suffix of source lines. Unindexed gaps, long or partial lines, ranking and the
  output budget can hide relevant evidence. With `relations=0`,
  RACE uses the previous keyword-only `Recall` block instead; that mode can expand a broad request up to
  99 % of the window for that call only.
- **What a request needs that left** (`named`, `recall`). A step that read a file the request names stays
  or comes back as text at the end of the view; the model can also ask for a message by name
  (`recall m00042`).
- **The anchor.** After a rewrite the anchor holds, in `[curator]` blocks, what left the view, each block
  within its budget in tokens (0 turns it off):
  - **rules** (`rules=2000`): the person's standing instructions, whole, from lines with cues such as
    never, always, don't, must, from now on, remember, nunca, siempre, prohibido, recuerda, a partir de
    ahora, and the lines the model restates as `Rule: …`. The ledger shrinks before these rules when the
    anchor is short, but recognition and inclusion are bounded; a correction is not guaranteed to remain
    visible in every request;
  - **notes** (`notes=3000`): the agent's own `Finding:` and `Plan:` lines (every finding once, the
    latest plan), written in its text or passed to the `note` tool, whose call is the note itself (a model
    that only calls tools answers a tool); the directives ask for them, so a settled fact is not worked
    out again. With `nudge=N` (off by default: a request for notes made early fixed wrong readings in
    measured runs) RACE does not rely on the model obeying: after N steps without a note it
    appends one request for the notes to the end of the last tool result (a `note` call when the host
    offers that tool, lines of the reply when it does not; never inside the cached prefix, at most once
    per N steps, only the latest request stays in view and it leaves once a note answers it). The request waits while the agent reads a file in parts (a read with a range), up to
    twice the count: with `n` the setting, it comes when `since_note ≥ n`, `since_nudge ≥ n` and
    (not mid-read or `since_note ≥ 2n`);
  - **pins** (`pin=4000`): the files the person's requests name, whole, as last read, and the files the
    agent itself wrote, whole as last written (up to 1,500 tokens each, head and tail kept), newest
    first, scratch files dropped first; a later edit marks a written file "re-read before trusting", a
    large edit or a failed write drops it, a new write replaces it;
  - **the ledger** (`ledger=6000`): what the blocks above leave of 80% of the view's target goes to the
    lines of the moved-out messages whose names (paths, identifiers, values, hosts) are most likely to be
    taken again, chosen greedily by worth per token; hexdumps and bare data stay out, and a line the
    person or the agent wrote weighs twice a tool's output;
  - **the map**: the requests that moved out, each with the agent's closing reply, and the files changed
    and commands run in them.
- **Pockets (off by default).** With `pockets=1` RACE takes the provider to keep more than the
  last request: the last view sent on each topic (its pocket) lives `life` seconds. Back on a topic whose
  pocket lives, the switch costs nothing, and only a pocket that is gone counts as a miss. Nothing more
  is cut for it: the setting for long work that needs all it holds and is taken up again later. How long
  the provider keeps a view is also learned from what it says it read from its cache: a pocket it no
  longer gave, older than a minute, lowers the lifetime, and one it gave older than that raises it back.
  With `pockets=2`, a view whose pocket is gone is read again whole anyway, so it is cut down to the cap's
  floor then, for free, and a cut past where the cache stops is priced as free. On the recorded sessions
  replayed with a request every 30 s and a 2 h pause every 40, input cost falls up to 14 %, but up to
  2.8 times as many words the agent used later had left the view. `ttl` and `cold` are not settings.
  The blocks that left the view are not stored as text anywhere: they come back by the agent reading the
  file or running the command again. RACE's state is saved in `<id>.jsonl.curator` beside the
  session, so a resume replays only later replies; the session file is unchanged.
- **Directives (off by default).** With `directives=1` RACE appends its efficiency directives to the
  system prompt, identical on every request so they stay cached; `nexo prompt` shows them. The default view
  is pure: the model gets no order the whole history would not give it.

The default spec (`D_SPEC` in the crate), with a default for every value; a test keeps this copy equal
to it:

```
threshold=0.02;head=turn;recall=1;link=0.5;rule=rent;birth=squeeze;eoq=16000;ledger=6000;notes=3000;rules=2000;pin=4000;protect=12;directives=0;nudge=0;close=2;ahead=0.25;margin=2.25;dedup=3;live=1;lead=1;aim=1;follow=1;brief=1;digest=1;hold=1;asked=3;fresh=1;still=32000;sup=1;named=64000;mission=1;apart=8000;check=4000;every=4;ratio=0.1;least=0.0004;floor=0.6;cap=0;target=10000;hard=0;cut=age;cards=8;stale=1;pockets=0;epoch=1;life=3600;kept=0;lcalls=12;lahead=0.2;lmargin=1;trim=0;need=0;relations=1;segments=0
```

| setting | default | what it sets |
|---|---|---|
| `relations=0/1` | `1` | Quote relevant original lines with their sources in the request tail. Set `relations=0` for the previous keyword-only `Recall` block. |
| `eoq=K` | `16000` | the view after a rewrite, in tokens, for the EOQ cap `K + Q*`; used when the first message and the protected tail do not fit the target |
| `ledger=N` | `6000` | the ledger, at most what the blocks leave of 80% of the view's target |
| `rules=N` | `2000` | the person's standing instructions and `Rule:` lines, whole |
| `notes=N` | `3000` | the agent's `Finding:` and `Plan:` lines |
| `pin=N` | `4000` | the files the request names, as last read, and the files the agent wrote, as last written |
| `nudge=N` | `0` | steps without a note (a `Finding:`/`Plan:` line or a `note` call) before RACE asks for one (0 turns it off) |
| `close=N` | `2` | an answered request keeps only the request and its reply; the calls made for it leave by the rent rule |
| `margin=M` | `2.25` | a cut (idle steps, unused outputs, the cap) is made only when what it saves is `M` times what rewriting the view behind it costs |
| `named=N` | `64000` | a step that read a file the latest request names stays, up to `N` tokens of such reads (at most half the view budget when there is one; 0: off) |
| `mission=1` | on | a step that read a file the thread's first message lists stays until a request of the thread names that file, once a later request took up another file of that list |
| `live=1` | on | outputs of the open request that no later message drew on go idle and leave when that pays |
| `digest=1`, `hold=1` | on | what the agent has not yet written about is not idle and does not count toward the cap |
| `dedup=3` | `3` | a run of 3+ lines already whole in the view goes as a pointer to it (`asked=3`: not when asked again, unless the same call gave the very same output: then one line says nothing changed) |
| `fresh=1` | `1` | the output just asked for goes whole; its repeated runs go as pointers from the next request on (a pointer in a fresh output sends the agent looking for the lines) |
| `still=32000` | `32000` | the latest outputs the agent has not written about yet (no text, no note since), up to this many tokens, leave only as an exact copy of a later output, never on a guess, cap or not; older ones past the budget may go on a guess, so the view stays bounded when the agent never writes |
| `stale=1` | on | past the cap, a read of a file that a later edit or write of it (one that did not fail) changed leaves with the exact copies, before any guess; its note names the file and the message of the edit, and says to read the file again (or `recall`, when the host offers it); decided only at a cut, so the view between cuts stays as sent |
| `target=10000` | `10000` | the working window: the priced cap runs with this budget (the cut lands on it and starts where rewriting pays: the extra tokens kept, times the cache price, times the calls still to come (`ahead` of the calls so far, at least 4), plus a quality term past 100k tokens, against `margin` times the cost of sending the new prefix; with `ahead=0`, at twice the target), so what the history shows dead (exact copies, reads out of date) leaves when that is cheaper than keeping it; `still` is bounded by `target` minus the system prompt and the sticky set (at least 4000; with no `cap`, `still` stays flat) |
| `cap=0` | off | a fixed trigger instead of the cost rule: past it the oldest results the agent is not working from leave, oldest first, whatever the cache costs, down to `target` in one batch (0: off). The view stays at or under `cap` unless the sticky set alone is larger (the request, the agent's own text, the latest `file now`, the last check, the latest step); a request-named file's read is held until `hard` |
| `hard=0` | off | the ceiling when the model's window is unknown (0: none); with a window it is 95 % of it, never a fixed number. Past it the oldest sticky results leave too, as pointers; never the request, the agent's own messages, the latest `file now` of each path or the last `check:` |
| `cut=age` | `age` | what leaves first when the priced cap cuts: the oldest (`cover`, `need`, `copies` are the others; `cover` leaves what tells the least, and forgot more on the fixtures) |
| `pockets=0` | off | 1: the last view sent on each topic stays in the provider's cache for `life` seconds; 2: also cut a view whose pocket is gone (see Pockets above) |
| `epoch=1` | on | with a `target`, the view is rewritten only at an epoch: once keeping its growth costs more than a new prefix (the cost rule above) or it reaches the ceiling. Between epochs it only grows at the end and the cache holds all of it but the last request; the closing of answered requests, the dead outputs, the topic split and the window cut all wait for the epoch. 0: each happens when it pays by itself |
| `life=S` | `3600` | the most seconds a pocket is taken to live; 0: only the last view, as a local server with one slot |
| `kept=N` | `0` | off. `1`: at an epoch the window cut and the closes land only when what leaves pays for the view it sends again: the tokens that leave, times the cache price, times the calls taken to be left (`lcalls=12` plus `lahead=0.2` per call made), against the uncached price of what stays behind the first change (`lmargin=1` times). `2`: the closes are also priced together with a cut that does not pay alone. `3`: nothing is priced ahead; an epoch that is due is made whole on a copy of the engine and lands only when the view it really makes pays for what it really sends again (the tokens the view loses, times the cache price, times the calls taken to be left, against the uncached price of what is sent again). A refused epoch leaves the view growing at its end and is tried again after `check` tokens; it lands whatever it costs once the view would go out past what the agent works from (the sticky set, `still`, 8k and the `target`). The first view, a view past the ceiling and a fixed `cap` always land. `4`: also tries each `check` tokens past the fire point. Off by default. Measured 2026-11-10 on the 484 recorded sessions (cold replay, 10 % cache price), `3` against `0`: input cost 5.1539 $ against 5.1887 $ (0.67 % lower), 216 forgotten words against 223, 6 sessions dearer than plain history against 11; but the long fixture (marathon-D) costs 0.1278 $ against 0.1263 $, and a session that only reads (realm100) reaches 52k tokens before it is cut, past the 50k the tests allow it |
| `trim=0` | off | the frontier trim: on the request after the agent replied to an output, the parts of it between the first and the last that the reply named nothing of leave, while its message is still the last one the cache holds (the rewrite sends again only what stays of that message and the reply behind it, and is made when the rent saved over the calls still to come, 12 plus a fifth of the calls so far, is more than that). An error, a failed output and what the sticky set holds (a failing run, a file the request names or the agent changed, what a `recall` brought back) stay whole. 1: of what a process printed, the parts that name nothing the rest of the view does not hold; 2: also its parts with names of their own, of which the first line that holds each of those names stays; 3: the same of every output, a file read too. It runs between epochs as well, since it changes only the last message the cache holds |
| `need=0` | off | the names-kept rule: a part of an output leaves once the agent has written about the output (text or a note after it), no name of the part was said in the last `N` replies, and each name it holds has another place in the view or stays on the first line of the part that holds it (the lines are of the original text, as with `trim=2`: no summary, no new kind of text). The parts wait in a list by message and each request takes the batch that pays: the cut at the message `k` where `ratio` times the tokens that leave from `k` on, times the calls left (`lcalls` plus `lahead` per call made), is more than `1 - ratio` times what is sent again from `k` on; else nothing. The places that hold each name are counted as results enter and leave, not counted again per request. An error, a failed output, the first and last part of an output and the sticky set stay whole. `N` is the idle replies (`2` is the one simulated). Off by default: simulated, not replayed on the view. Simulated 2026-11-10 on the recorded sessions from plain history (priced like the replay): medium sessions cost 0.8519 of plain at idle 2 (0.7685 with no idle gate, 0.8860 at 4) and send 0.7043 of its tokens, 0 forgotten words by construction, 185 copied lines lost in 42 replies; stacking on what the view already closes is not measured |
| `directives=N` | `0` | 1 appends the efficiency directives to the system prompt |
| `protect=M` | `12` | the last `M` messages never leave the view |

A spec is `key=value` pairs separated by `;` (a value may hold a comma), laid
over the default; every number is 0 or more. A pair RACE cannot run (an unknown name, a value of
the wrong kind, or a setting it does not support, such as `ttl=60`) is left out, the rest still applies,
and a warning names it.


## The ledger, in more detail

The ledger is where most of the moved-out knowledge survives, so what it keeps matters:

- **Worth per token.** Lines are scored by the names they carry (paths, identifiers, values, hosts) and
  how likely each name is to be taken again; the greedy pick fills the budget by worth per token.
- **One form, four rows.** When a message holds many rows of the same shape (a table, a listing, the
  monsters of a game, the entries of a directory), the ledger keeps the first four and marks how many more
  there were (`… (+N more rows of the same form)`). A signed number is still a number, so `L -3 K 19` and
  `L 16 K 200` are one form.
- **Noise stays out.** Hexdumps, bare data and what a binary says about itself (section names, format
  strings, library symbols, disassembly labels, pointers printed in decimal) are not worth their tokens
  and never enter.
- **A file's body weighs 0.3.** The lines of a file the agent read or wrote are on disk, one read
  away, and the pins hold what it wrote; the ledger wants the file's name and shape, not its text.
- **People weigh twice.** A line the person or the agent wrote weighs twice a tool's output.

On a 100-step `realm` recording this took the ledger from 588 lines to 55 without losing the commands,
paths, breakpoints and data rows the later steps used.

## Reading the screen: the mark on each tool card

Every tool card in the transcript ends its first line with what the last model call did with that output:

| Mark | Meaning |
|---|---|
| `● same prefix` | Sent whole, in the start of the request that is the same as the last call's. Only a local guess that the provider's cache serves it, not a confirmed cache hit. |
| `● sent` | Sent whole, after the point where the request changed. Its billed rate is not established. |
| `◐ trimmed` | Sent shortened: errors, results and the first and last lines kept, with a note naming what was cut. |
| `○` | Set aside: left out of this call (the glyph alone, no word). The model did not see it this time, but it stays in the history under its name: nothing is lost. |
| `↺ recalled` | It had been set aside and came back, whole or in part, because the model asked for it (`recall`) or the work returned to it. |
| `? unknown` | Whether the output was sent could not be established. |

Set aside is RACE's main saving: the view stays small while the history keeps everything. Recalled is
the proof that leaving something out is reversible.

## RACE diagrams

RACE stands for Relation Algorithm Context Engine. The figures in the overview refer to the [offline replay](results.md#benchmark-charts), not live model calls.

<p align="center"><img src="img/race-engine.svg" width="900" alt="How RACE works: the full history stays on disk; the engine squeezes logs, masks old tool output into stubs that can be recalled by id, remembers files, facts, conflicts and open failures, and rewrites the cached prefix only when it pays. The model sees a locked first message, a byte-stable cached prefix and one fresh tail with the evidence for this step. 11 steps against 25 to 28, 4x smaller peak context, 2.6x more Claude and 3.4x more Gemini per dollar, zero summaries."></p>

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/flow-dark.svg">
  <img alt="Where RACE sits: full history stays on disk; RACE squeezes logs at birth, masks old tool output into recallable stubs while keeping m0 and prose untouched, gates prefix rewrites by provider cache math and the 200k long-context tier, maintains working state for files, facts, conflicts and failures, and places persistent TurnEvidence in a single ephemeral tail after the cache breakpoint" src="img/flow.svg" width="900">
</picture>
</p>

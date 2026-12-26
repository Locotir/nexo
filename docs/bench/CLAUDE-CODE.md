# nexo against Claude Code, 2026-12-26

2026-12-26T12:10 to 2026-12-26T21:06, claude-sonnet-5-6 at medium effort. nexo 0.3.5 (e12a75f), Claude Code 2.1.354.

## Setup

Three tasks, each with five seeds. The two runs of a pair get the same files.

- **L2, bug hunt**, 6 messages in one session: a small order system with four seeded bugs. Find them, fix them, add a test.
- **L1, inventory tool**, 8 messages in one session: a command line tool built step by step.
- **V3, animated chart**, 1 message: a web page that plays a bar chart race from a data file, without libraries.

The plan (tasks, checks, order, limits, what is thrown away) was fixed before the first run. The two runs of a pair follow each other, and the side that starts changes with every pair. One exception: a game opened on the PC threw away six starts of L1-r2, so its second run came 2.5 hours after the first. The race also paused for about 4 hours between repetitions 4 and 5. Each run starts in a new home folder and a sandbox; the hidden checks are not visible inside. The messages are pasted into the real interface, and the clock runs from a message to the final answer of its turn. A step is one model call. Time also depends on the load of the server at that minute.

## Where nexo loses (medians of the solved runs)

- L2, seconds: nexo 63, Claude Code 56 (+12 %; nexo lower in 3 of the 5 pairs that both solved)
- V3, seconds: nexo 34, Claude Code 31 (+11 %; nexo lower in 2 of the 5 pairs that both solved)

## Where nexo wins or is equal

- L2, solved: nexo 5 of 5, Claude Code 5 of 5
- L2, steps: nexo 16, Claude Code 18 (-11 %; nexo lower in 4 of the 5 pairs that both solved)
- L2, tokens: nexo 520,830, Claude Code 711,746 (-27 %; nexo lower in 5 of the 5 pairs that both solved)
- L2, dollars: nexo 0.235, Claude Code 0.267 (-12 %; nexo lower in 4 of the 5 pairs that both solved)
- L1, solved: nexo 5 of 5, Claude Code 5 of 5
- L1, seconds: nexo 275, Claude Code 282 (-2 %; nexo lower in 4 of the 5 pairs that both solved)
- L1, steps: nexo 21, Claude Code 27 (-22 %; nexo lower in 5 of the 5 pairs that both solved)
- L1, tokens: nexo 1,054,334, Claude Code 1,468,474 (-28 %; nexo lower in 5 of the 5 pairs that both solved)
- L1, dollars: nexo 0.677, Claude Code 0.689 (-2 %; nexo lower in 3 of the 5 pairs that both solved)
- V3, solved: nexo 5 of 5, Claude Code 5 of 5
- V3, steps: nexo 7, Claude Code 8 (-12 %; nexo lower in 5 of the 5 pairs that both solved)
- V3, tokens: nexo 170,696, Claude Code 217,556 (-22 %; nexo lower in 5 of the 5 pairs that both solved)
- V3, dollars: nexo 0.131, Claude Code 0.157 (-17 %; nexo lower in 5 of the 5 pairs that both solved)

## Solved, stopped and all runs

Medians; for the solved runs with the lowest and the highest value.

| task | side | solved | stopped | s, solved | s, all | tokens, solved | tokens, all | USD, solved | USD, all |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| L2 | nexo | 5 of 5 | 0 | 63 (46 to 72) | 63 | 520,830 (338,088 to 574,971) | 520,830 | 0.235 (0.167 to 0.266) | 0.235 |
| L2 | Claude Code | 5 of 5 | 0 | 56 (47 to 69) | 56 | 711,746 (569,544 to 775,310) | 711,746 | 0.267 (0.250 to 0.302) | 0.267 |
| L1 | Claude Code | 5 of 5 | 0 | 282 (260 to 372) | 282 | 1,468,474 (1,280,799 to 1,646,314) | 1,468,474 | 0.689 (0.670 to 0.777) | 0.689 |
| L1 | nexo | 5 of 5 | 0 | 275 (257 to 338) | 275 | 1,054,334 (973,097 to 1,351,313) | 1,054,334 | 0.677 (0.620 to 0.811) | 0.677 |
| V3 | nexo | 5 of 5 | 0 | 34 (28 to 39) | 34 | 170,696 (148,319 to 179,203) | 170,696 | 0.131 (0.116 to 0.141) | 0.131 |
| V3 | Claude Code | 5 of 5 | 0 | 31 (26 to 36) | 31 | 217,556 (213,512 to 261,012) | 217,556 | 0.157 (0.145 to 0.172) | 0.157 |

This says something about these tasks, on these days, with these versions, and no more.
The tasks and their checks are by the author of nexo, and nexo had won on this bench before: they were chosen knowing that.
Claude Code runs with --safe-mode: no CLAUDE.md, skills, plugins, hooks, MCP servers, own commands or agents, output styles, workflows, themes or key bindings. nexo ran without personal customizations; its default `step_effort`, which lowers the effort after rounds that only read, was switched off so that every call has medium effort, and the window, reply size and prices of the model were set by hand.
The medians are over solved runs only, so a dear or slow run that hit a cap is not in them. The columns "all" have every run; a capped run counts there with what it had used when it was stopped.
A pair is one repetition: the same problem on both sides. Only pairs that both sides solved are compared.
Five of five pairs is what chance gives once in 16 (two-sided sign test, p = 0.0625); five of five solved is compatible with a true rate of 48 % (95 % limit).
Dollars are tokens at list price, not a bill: every cache write at the 5 minute price, the first reads of a run as writes. "As written" has neither rule. Without them nexo costs less in 9 of 15 pairs, and its median on the animated chart is 2 % higher.

## Every run

| run | order | solved | s | steps (helper) | input | cache read | cache write | output | tokens | USD | USD as written | stop | server errors | failed checks |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| L1-r1-nexo | 2 | yes | 318 | 22 (0) | 5,051 | 1,084,862 | 86,619 | 44,375 | 1,220,907 | 0.779 | 0.779 | finished | 0 |  |
| L1-r1-claude-code | 1 | yes | 260 | 27 (2) | 1,466 | 1,286,999 | 52,311 | 36,792 | 1,377,568 | 0.689 | 0.704 | finished | 0 | T4 t4_history_lines |
| L1-r2-nexo | 1 | yes | 262 | 20 (0) | 5,291 | 932,472 | 78,970 | 37,601 | 1,054,334 | 0.677 | 0.677 | finished | 0 |  |
| L1-r2-claude-code | 2 | yes | 281 | 26 (2) | 1,464 | 1,366,053 | 63,581 | 37,376 | 1,468,474 | 0.727 | 0.763 | finished | 0 |  |
| L1-r3-nexo | 2 | yes | 257 | 21 (0) | 5,856 | 860,823 | 72,243 | 34,175 | 973,097 | 0.620 | 0.620 | finished | 0 |  |
| L1-r3-claude-code | 1 | yes | 282 | 24 (2) | 1,460 | 1,187,148 | 55,636 | 36,555 | 1,280,799 | 0.687 | 0.706 | finished | 0 | T4 t4_history_lines |
| L1-r4-nexo | 1 | yes | 338 | 24 (0) | 9,044 | 1,208,781 | 88,436 | 45,052 | 1,351,313 | 0.811 | 0.811 | finished | 0 |  |
| L1-r4-claude-code | 2 | yes | 372 | 30 (2) | 1,474 | 1,410,427 | 51,009 | 33,796 | 1,496,706 | 0.670 | 0.682 | finished | 0 |  |
| L1-r5-nexo | 2 | yes | 275 | 20 (0) | 5,501 | 900,430 | 77,723 | 37,897 | 1,021,551 | 0.674 | 0.674 | finished | 0 |  |
| L1-r5-claude-code | 1 | yes | 292 | 28 (2) | 1,468 | 1,536,039 | 70,215 | 38,592 | 1,646,314 | 0.777 | 0.819 | finished | 0 |  |
| L2-r1-nexo | 1 | yes | 72 | 16 (0) | 3,621 | 469,028 | 43,383 | 10,291 | 526,323 | 0.266 | 0.266 | finished | 0 |  |
| L2-r1-claude-code | 2 | yes | 47 | 19 (2) | 1,319 | 679,996 | 23,865 | 6,566 | 711,746 | 0.250 | 0.227 | finished | 0 |  |
| L2-r2-nexo | 2 | yes | 46 | 14 (0) | 527 | 316,935 | 29,798 | 5,977 | 353,237 | 0.167 | 0.167 | finished | 0 |  |
| L2-r2-claude-code | 1 | yes | 55 | 18 (2) | 1,317 | 680,178 | 24,701 | 7,711 | 713,907 | 0.269 | 0.242 | finished | 0 |  |
| L2-r3-nexo | 1 | yes | 63 | 17 (0) | 3,908 | 469,491 | 39,149 | 8,282 | 520,830 | 0.235 | 0.235 | finished | 0 |  |
| L2-r3-claude-code | 2 | yes | 56 | 15 (2) | 1,311 | 536,807 | 23,200 | 8,226 | 569,544 | 0.255 | 0.227 | finished | 0 |  |
| L2-r4-nexo | 2 | yes | 66 | 17 (0) | 4,277 | 519,709 | 42,074 | 8,911 | 574,971 | 0.255 | 0.255 | finished | 0 |  |
| L2-r4-claude-code | 1 | yes | 69 | 19 (2) | 1,319 | 736,650 | 27,587 | 9,754 | 775,310 | 0.302 | 0.280 | finished | 0 |  |
| L2-r5-nexo | 1 | yes | 48 | 13 (0) | 716 | 300,364 | 30,587 | 6,421 | 338,088 | 0.172 | 0.172 | finished | 0 |  |
| L2-r5-claude-code | 2 | yes | 58 | 18 (2) | 1,317 | 674,746 | 26,283 | 7,590 | 709,936 | 0.267 | 0.247 | finished | 0 |  |
| V3-r1-nexo | 1 | yes | 31 | 6 (0) | 899 | 127,275 | 15,740 | 4,405 | 148,319 | 0.124 | 0.098 | finished | 0 |  |
| V3-r1-claude-code | 2 | yes | 31 | 8 (2) | 1,459 | 199,076 | 12,844 | 4,177 | 217,556 | 0.157 | 0.113 | finished | 0 |  |
| V3-r2-nexo | 2 | yes | 34 | 6 (0) | 962 | 119,282 | 27,704 | 4,756 | 152,704 | 0.131 | 0.131 | finished | 0 |  |
| V3-r2-claude-code | 1 | yes | 30 | 8 (2) | 1,457 | 198,606 | 11,522 | 4,232 | 215,817 | 0.153 | 0.107 | finished | 0 |  |
| V3-r3-nexo | 1 | yes | 28 | 7 (0) | 1,100 | 151,198 | 14,807 | 3,591 | 170,696 | 0.116 | 0.090 | finished | 0 |  |
| V3-r3-claude-code | 2 | yes | 35 | 9 (2) | 1,459 | 238,110 | 13,258 | 5,158 | 257,985 | 0.170 | 0.127 | finished | 0 |  |
| V3-r4-nexo | 2 | yes | 36 | 7 (0) | 1,224 | 143,361 | 27,558 | 4,867 | 177,010 | 0.134 | 0.134 | finished | 0 |  |
| V3-r4-claude-code | 1 | yes | 26 | 8 (2) | 1,459 | 197,517 | 10,978 | 3,558 | 213,512 | 0.145 | 0.098 | finished | 0 |  |
| V3-r5-nexo | 1 | yes | 39 | 7 (0) | 1,234 | 154,788 | 17,882 | 5,299 | 179,203 | 0.141 | 0.116 | finished | 0 |  |
| V3-r5-claude-code | 2 | yes | 36 | 9 (2) | 1,460 | 240,566 | 13,971 | 5,015 | 261,012 | 0.172 | 0.130 | finished | 0 |  |

Thrown away and repeated: 6

- L1-r2-claude-code: a game was opened (0.240 USD)
- L1-r2-claude-code: a game was opened (0.000 USD)
- L1-r2-claude-code: a game was opened (0.000 USD)
- L1-r2-claude-code: a game was opened (0.000 USD)
- L1-r2-claude-code: a game was opened (0.000 USD)
- L1-r2-claude-code: a game was opened (0.000 USD)

Spent, everything included: 10.94 USD at list price.

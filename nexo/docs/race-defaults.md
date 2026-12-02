# RACE defaults

The built-in RACE engine starts from this specification, before user overrides. The
source of truth is `D_SPEC` in `crates/nexo-race/src/params.rs`; a unit test
checks that this copy stays in sync. `segments=0` leaves experimental segments
disabled by default.

```text
threshold=0.02;head=turn;recall=1;link=0.5;rule=rent;birth=squeeze;eoq=16000;ledger=6000;notes=3000;rules=2000;pin=4000;protect=12;directives=0;nudge=0;close=2;ahead=0.25;margin=2.25;dedup=3;live=1;lead=1;aim=1;follow=1;brief=1;digest=1;hold=1;asked=3;fresh=1;still=32000;sup=1;named=64000;mission=1;apart=8000;check=4000;every=4;ratio=0.1;least=0.0004;floor=0.6;cap=0;target=10000;hard=0;cut=age;cards=8;stale=1;pockets=0;epoch=1;life=3600;kept=0;lcalls=12;lahead=0.2;lmargin=1;trim=0;need=0;relations=1;segments=0
```


## Inspecting the last view

In the TUI, Ctrl+F keeps its transcript matches and adds matching RACE message
previews, marked **in view** or **evicted**. Use Up/Down to select a match and
Enter to open its known transcript source; if no source mapping is available,
Enter opens the stub and browsable related message IDs instead. `/explore` and
`/explore race` browse the live curator's last prepared view, with in-view items
first; `/explore <query>` still searches the displayed transcript locally. The
preview contains at most 256 recent messages, 240 characters per stub and eight
shared-key relations per item. These links are not causal claims, and **in view**
includes partly cut messages: it does not guarantee every original word was sent
or that the provider received the request. Opening either search requests a fresh
snapshot without asking the model or recalling anything into its context.

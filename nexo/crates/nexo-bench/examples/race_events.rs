//! Per-session mask and recall counts from the session records: `cargo run -p nexo-bench --example race_events -- FILE...`
//! (`FILE` is a `~/.nexo/sessions/*.jsonl`). Prints one line per file and a total; reads the `race` lines only.

use nexo_race::events::{read_events, EventStats};

fn line(name: &str, s: &EventStats) -> String {
    let tools: Vec<String> = s.by_tool.iter().map(|(k, (m, r))| format!("{k}:{m}/{r}")).collect();
    format!(
        "{name}: masks={} recalls={} orig_tok={} stub_tok={} saved_tok={} recalled_tok={} recalls_per_1k_masked={:.2} mean_rounds_to_recall={:.1} by_tool(mask/recall)=[{}]",
        s.masks,
        s.recalls,
        s.orig_tokens,
        s.stub_tokens,
        s.saved_tokens(),
        s.recalled_tokens,
        s.recalls_per_1k_masked(),
        s.mean_rounds_to_recall(),
        tools.join(" ")
    )
}

fn main() {
    let mut total = EventStats::default();
    for path in std::env::args().skip(1) {
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("{path}: cannot be read");
            continue;
        };
        let s = read_events(&text);
        println!("{}", line(&path, &s));
        total.masks += s.masks;
        total.recalls += s.recalls;
        total.orig_tokens += s.orig_tokens;
        total.stub_tokens += s.stub_tokens;
        total.recalled_tokens += s.recalled_tokens;
        total.rounds_since += s.rounds_since;
        for (k, (m, r)) in s.by_tool {
            let t = total.by_tool.entry(k).or_insert((0, 0));
            t.0 += m;
            t.1 += r;
        }
    }
    println!("{}", line("total", &total));
}

use super::*;
use crate::render::markdown::text_of;

#[test]
fn renders_horizontal_flowchart_with_box_drawing_and_labels() {
    let md = "flowchart LR\n  A[Client] -->|HTTPS| B{Router}\n  B -->|OK| C[(Postgres)]";
    let lines = render(md, 80, &Theme::nexo()).expect("flowchart");
    let joined = lines.iter().map(text_of).collect::<Vec<_>>().join("\n");
    assert!(joined.contains("Client") && joined.contains("Router") && joined.contains("Postgres"), "{joined}");
    assert!(joined.contains("HTTPS") && joined.contains('▶'), "{joined}");
    assert!(lines.iter().all(|l| width(&text_of(l)) <= 80), "{joined}");
}

#[test]
fn renders_sequence_diagram_with_lifelines_and_arrows() {
    let md =
        "sequenceDiagram\n  participant C as Client\n  participant S as API\n  C->>S: POST /login\n  S-->>C: 200 OK";
    let lines = render(md, 70, &Theme::nexo()).expect("sequence");
    let joined = lines.iter().map(text_of).collect::<Vec<_>>().join("\n");
    assert!(joined.contains("Client") && joined.contains("API"), "{joined}");
    assert!(joined.contains("POST /login") && joined.contains("200 OK"), "{joined}");
    assert!(joined.contains('▶') && joined.contains('◀'), "{joined}");
    assert!(lines.iter().all(|l| width(&text_of(l)) <= 70), "{joined}");
}

#[test]
fn renders_state_and_pie_diagrams_within_width() {
    let st = "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running : start\n  Running --> [*]";
    let slines = render(st, 50, &Theme::nexo()).expect("state");
    let sjoined = slines.iter().map(text_of).collect::<Vec<_>>().join("\n");
    assert!(sjoined.contains("Idle") && sjoined.contains("Running") && sjoined.contains("start"), "{sjoined}");

    let pie = "pie title Token split\n  \"Cached\" : 74\n  \"Fresh\" : 26";
    let plines = render(pie, 50, &Theme::nexo()).expect("pie");
    let pjoined = plines.iter().map(text_of).collect::<Vec<_>>().join("\n");
    assert!(pjoined.contains("Token split") && pjoined.contains("74.0%") && pjoined.contains("26.0%"), "{pjoined}");
    assert!(plines.iter().all(|l| width(&text_of(l)) <= 50), "{pjoined}");
}

#[test]
fn narrow_widths_never_overflow_or_panic() {
    let md = "flowchart TD\n  A[Very Long Node Name Here] -->|edge label| B[Another Long Node]\n  B --> C[Third]";
    for w in [12, 20, 32, 60] {
        let lines = render(md, w, &Theme::nexo()).expect("renders at narrow width");
        assert!(lines.iter().all(|l| width(&text_of(l)) <= w), "overflow at {w}");
    }
}

/// A model writes `·`, accents, CJK and emoji in its diagrams. Each renderer cuts the text it parses, and a cut
/// inside a character ended nexo (`A --> B · C`): a wide character at any place of any diagram is drawn, or the
/// diagram is left as source, and from 40 columns up nothing it draws is wider than asked (narrower, the code
/// block's box clips what a diagram cannot fit).
#[test]
fn a_wide_character_anywhere_in_a_diagram_never_panics_or_overflows() {
    let diagrams = [
        "flowchart LR\n  A[Client] -->|HTTPS| B{Router} -.-> C[(DB)]\n  B -- ok --> D & E\n  D <--> E",
        "graph TD\n  subgraph S [Group]\n  A((x)) ==> B([y])\n  end\n  B --- C{{z}} -.- D",
        "sequenceDiagram\n  participant C as Client\n  C->>S: POST /login\n  S-->>C: 200 OK\n  Note over C: done",
        "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running : start\n  Running --> [*]",
        "pie title Split\n  \"Cached\" : 74\n  \"Fresh\" : 26",
    ];
    let theme = Theme::nexo();
    for src in diagrams {
        for ch in ['·', 'é', '漢', '🦀'] {
            for at in (0..=src.len()).filter(|&i| src.is_char_boundary(i)) {
                let mut s = src.to_string();
                s.insert(at, ch);
                for w in [12, 40, 100] {
                    if let Some(lines) = render(&s, w, &theme) {
                        let fits = w < 40 || lines.iter().all(|l| width(&text_of(l)) <= w);
                        assert!(fits, "wider than {w}: {s:?}");
                    }
                }
            }
        }
    }
}

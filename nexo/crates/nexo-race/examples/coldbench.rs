//! CLI runner for RACE-ColdBench v3: runs the 6-archetype × 4-pricing-vector predictive offline
//! evaluation suite, checks the 8-dimension Pareto gate, optionally annotates golden `.jsonl`
//! fixtures, and optionally exports Layer 2 frozen single-turn counterfactual probes.
//!
//! Usage:
//!   cargo run --release -p nexo-race --features sim --example coldbench
//!   cargo run --release -p nexo-race --features sim --example coldbench -- --fixtures tests/fixtures
//!   cargo run --release -p nexo-race --features sim --example coldbench -- --export-probes /tmp/probes.json

use std::path::Path;

use nexo_race::sim::coldbench::{
    all_scenarios, annotate_fixture_edges, export_probes, format_suite_report, run_full_suite, DefUseKind, PolicyArm,
    PricingProfile,
};
use nexo_race::sim::input::{fixture_requests, transcript_requests};
use serde_json::Value;

fn scan_fixtures(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        eprintln!("could not read fixtures dir: {}", dir.display());
        return;
    };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect();
    paths.sort();

    let (mut files, mut total_edges, mut num_edges, mut id_edges, mut path_edges) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    for p in paths {
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let first: Value =
            text.lines().find(|l| !l.trim().is_empty()).and_then(|l| serde_json::from_str(l).ok()).unwrap_or_default();
        let reqs = if first.get("req").is_some() { fixture_requests(&text) } else { transcript_requests(&text) };
        if reqs.is_empty() {
            continue;
        }
        let edges = annotate_fixture_edges(&reqs);
        files += 1;
        total_edges += edges.len();
        num_edges += edges.iter().filter(|e| e.kind == DefUseKind::Numeric).count();
        id_edges += edges.iter().filter(|e| e.kind == DefUseKind::Identifier).count();
        path_edges += edges.iter().filter(|e| e.kind == DefUseKind::Path).count();
    }
    println!(
        "\n## Golden Fixture Def-Use Annotation ({files} fixtures)\n\
         - Total annotated edges: {total_edges} (numeric={num_edges}, identifier={id_edges}, path={path_edges})\n"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = run_full_suite();
    print!("{}", format_suite_report(&run));

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--fixtures" if i + 1 < args.len() => {
                scan_fixtures(Path::new(&args[i + 1]));
                i += 2;
            }
            "--export-probes" if i + 1 < args.len() => {
                let scenarios = all_scenarios();
                let mut all_probes = Vec::new();
                for s in &scenarios {
                    all_probes.extend(export_probes(s, &PolicyArm::RaceDefault, PricingProfile::CODEX));
                }
                let json = serde_json::to_string_pretty(&all_probes).expect("serialize probes");
                std::fs::write(&args[i + 1], json).expect("write probes file");
                println!("Exported {} frozen counterfactual probes to {}", all_probes.len(), args[i + 1]);
                i += 2;
            }
            _ => i += 1,
        }
    }

    if !run.gate.passed {
        std::process::exit(1);
    }
}

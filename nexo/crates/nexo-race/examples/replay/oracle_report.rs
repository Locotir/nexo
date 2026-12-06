//! The oracles and the exact optimum the view is weighed against, printed after the totals.

use super::*;

/// Prints each oracle's cost next to this view's (`now`), the fair oracle as the reference, the exact
/// optimum and what plain mode sends, by kind.
pub(super) fn print_oracles(
    requests: &[Request],
    times: &[f64],
    life: f64,
    no_oracle: bool,
    per_view: &[(i64, i64)],
    (plain, now): (f64, f64),
    (sum_miss, sum_hit): (i64, i64),
) {
    let share = |part: i64, whole: i64| if whole > 0 { 100.0 * part as f64 / whole as f64 } else { 0.0 };
    let mut fair = None;
    let mut fair_sent = 0;
    let mut fair_optimum = None;
    if !no_oracle {
        for (chunk, digest, what) in [
            (0, Digest::No, "whole results"),
            (1, Digest::No, "results down to the lines used later"),
            (1, Digest::Text, "results the agent has written about down to the lines used later"),
            (1, Digest::Evidence, "results the agent has written or acted on down to the lines used later"),
        ] {
            let (or, per, loss) = [false, true]
                .map(|b| oracle(requests, b, chunk, digest, life, times))
                .map(|(m, h, per, loss)| (dollars(m, h), per, loss))
                .into_iter()
                .fold((f64::MAX, Vec::new(), Loss::default()), |a, b| if b.0 < a.0 { b } else { a });
            if digest == Digest::Text {
                fair = Some(or);
                fair_sent = loss.sent;
            }
            if digest == Digest::Text && std::env::var("REPLAY_GAP").is_ok_and(|v| v == "1") {
                // the requests where this view costs most over the fair oracle, in millionths of a dollar
                let mut gaps: Vec<(usize, f64, f64)> = per_view
                    .iter()
                    .zip(&per)
                    .enumerate()
                    .map(|(i, (&(vm, vh), &(om, oh)))| (i + 1, 1e6 * dollars(vm, vh), 1e6 * dollars(om, oh)))
                    .collect();
                gaps.sort_by(|a, b| (b.1 - b.2).total_cmp(&(a.1 - a.2)));
                for (i, v, o) in gaps.iter().take(12) {
                    println!("r{i} gap {:.0} µ$ (view {v:.0}, fair oracle {o:.0})", v - o);
                }
            }
            println!(
            "oracle that cuts {what}: {or:.4} $; this view reaches {:.1}% of what it saves over plain; blind {} of {} tokens ({:.1}%), denied {} of {} ({:.1}%), forgotten {} words; sends {} tokens",
            if plain > or { 100.0 * (plain - now) / (plain - or) } else { 100.0 },
            loss.blind.0,
            loss.blind.1,
            share(loss.blind.0, loss.blind.1),
            loss.denied.0,
            loss.denied.1,
            share(loss.denied.0, loss.denied.1),
            loss.forgotten,
            loss.sent
        );
            let Some(pieces) = optimum_pieces(requests, chunk, digest) else {
                println!("  optimum, same rules: not defined, the history is rewritten between requests");
                continue;
            };
            let (lo, hi) = priced_optimum(&pieces, requests.len());
            let usd = |x: f64| x / 1e6;
            println!(
            "  optimum, same rules: {:.4} $ to {:.4} $ (rent {:.4} + rewrites {:.4}, {} cuts{}); the oracle above is {:.1} % over it",
            usd(lo.total),
            usd(hi.total),
            usd(lo.rent),
            usd(lo.rewrite),
            lo.cuts,
            if pieces.coarse { ", coarse" } else { "" },
            if lo.total > 0.0 { 100.0 * (or - usd(lo.total)) / usd(lo.total) } else { 0.0 }
        );
            if digest == Digest::Text {
                fair_optimum = Some((lo, hi, pieces.coarse));
            }
        }
    }
    if let Some(fair) = fair {
        println!(
            "fair oracle (reference: digested, lines used later): {fair:.4} $; this view {now:.4} $ is {:+.4} $ ({:+.1}%) from it; sends {fair_sent} tokens",
            now - fair,
            if fair > 0.0 { 100.0 * (now - fair) / fair } else { 0.0 }
        );
        if let Some((lo, hi, coarse)) = fair_optimum {
            let (m, h) = prices();
            let (rent, rewrite) = (h * (sum_miss + sum_hit) as f64 / 1e6, (m - h) * sum_miss as f64 / 1e6);
            let low = lo.total / 1e6;
            println!(
                "exact optimum (reference): {low:.4} $ to {:.4} $; this view ({now:.4} $ = rent {rent:.4} + rewrites {rewrite:.4}) is {:+.1} % from it{}",
                hi.total / 1e6,
                if low > 0.0 { 100.0 * (now - low) / low } else { 0.0 },
                if coarse { " (coarse)" } else { "" }
            );
        }
        let kinds = plain_kinds(requests);
        let sum: f64 = kinds.iter().sum();
        let pct = |k: usize| if sum > 0.0 { 100.0 * kinds[k] / sum } else { 0.0 };
        println!(
            "plain mode sends {:.0} tokens: system and tools {:.1} %, user {:.1} %, assistant text {:.1} %, assistant tool arguments {:.1} %, tool results {:.1} %",
            sum,
            pct(0),
            pct(1),
            pct(2),
            pct(3),
            pct(4)
        );
    }
}

//! Local provider spend from the same bounded scan as `/usage`. Never pro-rate a session total.

use super::Report;
use std::collections::BTreeMap;

/// `(today, this calendar month)`, by provider. No observations, an unknown price or an
/// incomplete period is not a recorded zero. Kept off the render path alongside the rankings.
#[derive(Debug, Default)]
pub struct ProviderSpend(BTreeMap<String, [Option<f64>; 2]>);

impl ProviderSpend {
    pub fn of(report: &Report) -> Self {
        if report.included != report.eligible {
            return Self::default();
        }
        let Ok(date) = time::Date::from_julian_day((report.today + 2_440_588) as i32) else {
            return Self::default();
        };
        let first = report.today - i64::from(date.day()) + 1;
        let mut sums = BTreeMap::<String, [Option<f64>; 2]>::new();
        let mut missing = BTreeMap::<String, [bool; 2]>::new();
        for session in &report.sessions {
            for provider in &session.undated_costs {
                missing.insert(provider.clone(), [true; 2]);
            }
            for (day, digest) in session.days.range(first..=report.today) {
                for (provider, cost) in &digest.provider_costs {
                    for i in if *day == report.today { 0..2 } else { 1..2 } {
                        if let Some(cost) = cost.filter(|_| !provider.is_empty()) {
                            *sums.entry(provider.clone()).or_default()[i].get_or_insert(0.0) += cost;
                        } else {
                            missing.entry(provider.clone()).or_default()[i] = true;
                        }
                    }
                }
            }
        }
        for (provider, amounts) in &mut sums {
            for (i, amount) in amounts.iter_mut().enumerate() {
                if amount.is_some_and(|n| !n.is_finite())
                    || ["", provider.as_str()].iter().any(|key| missing.get(*key).is_some_and(|m| m[i]))
                {
                    *amount = None;
                }
            }
        }
        Self(sums)
    }

    pub fn get(&self, provider: &str) -> [Option<f64>; 2] {
        self.0.get(provider).copied().unwrap_or_default()
    }
}

//! Local provider spend from the same bounded scan as `/usage`. Never pro-rate a session total.

use super::{ProviderCost, Report};
use std::collections::BTreeMap;

/// `(today, this calendar month)`, by provider. No observations, an unknown price or an
/// incomplete period is not a recorded zero. Kept off the render path alongside the rankings.
#[derive(Debug, Default)]
pub struct ProviderSpend(BTreeMap<String, [ProviderCost; 2]>);

impl ProviderSpend {
    pub fn of(report: &Report) -> Self {
        let Ok(date) = time::Date::from_julian_day((report.today + 2_440_588) as i32) else {
            return Self::default();
        };
        let first = report.today - i64::from(date.day()) + 1;
        let mut sums = Self::default();
        for session in &report.sessions {
            for provider in &session.undated_costs {
                for sum in sums.0.entry(provider.clone()).or_default() {
                    sum.partial = true;
                }
            }
            for (day, digest) in session.days.range(first..=report.today) {
                for (provider, cost) in &digest.provider_costs {
                    let amounts = sums.0.entry(provider.clone()).or_default();
                    for amount in &mut amounts[usize::from(*day != report.today)..] {
                        amount.usd += cost.usd;
                        amount.partial |= cost.partial;
                    }
                }
            }
        }
        // Unattributed calls can make a total incomplete, but never belong to any named account.
        let unknown = sums.0.remove("").unwrap_or_default();
        for amounts in sums.0.values_mut() {
            for (amount, gap) in amounts.iter_mut().zip(unknown) {
                amount.partial |= report.included != report.eligible || gap.partial;
            }
        }
        sums
    }

    /// Only complete totals.
    pub fn get(&self, provider: &str) -> [Option<f64>; 2] {
        self.recorded(provider).map(|cost| cost.filter(|c| !c.partial).map(|c| c.usd))
    }

    /// Known charges and their coverage for today and this calendar month.
    pub fn recorded(&self, provider: &str) -> [Option<ProviderCost>; 2] {
        self.0
            .get(provider)
            .copied()
            .unwrap_or_default()
            .map(|sum| (sum.usd > 0.0 && sum.usd.is_finite()).then_some(sum))
    }
}

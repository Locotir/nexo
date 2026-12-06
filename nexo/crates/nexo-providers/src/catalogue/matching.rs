//! Matching a model name the catalogue does not hold exactly: dated, gateway and prefix names.

use super::*;

pub(super) fn fuzzy(models: &BTreeMap<String, Entry>, model: &str) -> Option<Entry> {
    let m = model.to_ascii_lowercase();
    // Every id tied at the best length: a query that is a bare prefix scores all
    // the longer ids alike, and taking the alphabetically first would hand the
    // price of `-flash` to a model that may be `-pro`.
    let mut best = 0;
    let mut tied: Vec<&Entry> = Vec::new();
    for (id, e) in models {
        let i = id.to_ascii_lowercase();
        let len = if m.starts_with(&i) && m[i.len()..].starts_with(['-', ':', '@', '.']) {
            i.len()
        } else if i.starts_with(&m) && i[m.len()..].starts_with(['-', ':', '@', '.']) {
            m.len()
        } else {
            continue;
        };
        if len > best {
            best = len;
            tied.clear();
        }
        if len == best {
            tied.push(e);
        }
    }
    if tied.is_empty() {
        return None;
    }
    let mut e = narrowest(&tied);
    // a name that only one of the ids has would put `-flash` on a model that may be `-pro`
    if tied.iter().any(|t| t.name != e.name) {
        e.name = None;
    }
    Some(e)
}

/// One entry for several that stand for the same model (the same id at several vendors, or the ids a bare prefix
/// matches): the one with the smallest window (the safe one; an entry with a window beats one without). Its price
/// is the one they all agree on, or none: a wrong price counts against the spend limit, and the window and
/// the flags are still worth having without it.
pub(super) fn narrowest(holders: &[&Entry]) -> Entry {
    let mut e = (*holders
        .iter()
        .min_by_key(|e| (e.context.is_none(), e.context.unwrap_or(u32::MAX)))
        .expect("at least one entry"))
    .clone();
    e.pricing = agreed_price(holders.iter().filter_map(|h| h.pricing.as_ref()));
    e
}

/// The price several listings agree on: the same input and output rates, and for the rest a rate that a listing
/// leaves out (0, or no tier) takes the one another gives. None when there is no listing or two of them differ.
pub(super) fn agreed_price<'a>(prices: impl Iterator<Item = &'a Pricing>) -> Option<Pricing> {
    fn rate(a: f64, b: f64) -> Option<f64> {
        if a == 0.0 || a == b {
            Some(b)
        } else if b == 0.0 {
            Some(a)
        } else {
            None
        }
    }
    let mut out: Option<Pricing> = None;
    for p in prices {
        let Some(a) = out else {
            out = Some(*p);
            continue;
        };
        if a.input != p.input || a.output != p.output {
            return None;
        }
        let long = match (a.long, p.long) {
            (Some(x), Some(y)) if x != y => return None,
            (x, y) => x.or(y),
        };
        out = Some(Pricing {
            input: a.input,
            output: a.output,
            cache_read: rate(a.cache_read, p.cache_read)?,
            cache_write: rate(a.cache_write, p.cache_write)?,
            cache_write_1h: rate(a.cache_write_1h, p.cache_write_1h)?,
            long,
        });
    }
    out
}

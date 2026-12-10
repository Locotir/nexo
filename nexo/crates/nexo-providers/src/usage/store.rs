use std::collections::BTreeMap;
use std::sync::Mutex;

use nexo_core::auth;
use nexo_core::ProviderConfig;
use reqwest::header::HeaderMap;
use serde_json::Value;

use super::codex::{codex_from_event, codex_from_headers};
use super::copilot::copilot_from_header;
use super::limits::limits_from_headers;
use super::model::{slot_rank, PlanUsage, CLAUDE, CODEX, COPILOT, LIMITS, XAI};

/// The source actually selected by the existing quota reader. No login material is kept.
#[derive(Debug, Clone, PartialEq)]
pub enum Account {
    Key,
    Subscription(Option<PlanUsage>),
    Missing,
}

/// One in-memory snapshot for the usage window. Passive figures are shared by kind/host;
/// authenticated fetches also have a provider name, so two accounts need not share a quota.
#[derive(Debug, Clone, Default)]
pub struct Readings {
    plans: BTreeMap<String, PlanUsage>,
    accounts: BTreeMap<String, Account>,
    /// A family-wide reading may mix slots from different logins. Empty once more than one
    /// provider supplied that family, even if a provider has since signed out.
    owners: BTreeMap<String, String>,
}

static STORE: Mutex<Readings> =
    Mutex::new(Readings { plans: BTreeMap::new(), accounts: BTreeMap::new(), owners: BTreeMap::new() });
static CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Wakes when a reading is stored (one wake-up is kept for a listener that is not waiting yet).
pub fn changed() -> &'static tokio::sync::Notify {
    &CHANGED
}

pub fn snapshot() -> Readings {
    STORE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

impl Readings {
    pub fn account(&self, name: &str) -> Option<&Account> {
        self.accounts.get(name)
    }

    pub fn get(&self, kind: &str) -> Option<&PlanUsage> {
        self.plans.get(kind)
    }

    pub fn family_for(&self, name: &str, kind: &str) -> Option<&PlanUsage> {
        self.get(kind).filter(|_| self.owners.get(kind).is_none_or(|owner| owner == name))
    }

    pub fn reset_times(&self) -> impl Iterator<Item = i64> + '_ {
        let named = self.accounts.values().filter_map(|a| match a {
            Account::Subscription(p) => p.as_ref(),
            _ => None,
        });
        self.plans.values().chain(named).flat_map(|p| p.meters.iter().filter_map(|m| m.resets_at))
    }
}

/// Records the account type already observed during setup or a quota read, never the credential.
pub fn account_seen(name: &str, mut account: Account) {
    if let Account::Subscription(Some(p)) = &mut account {
        for m in &mut p.meters {
            m.observed_at.get_or_insert(p.seen);
        }
    }
    let mut store = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let previous = store.accounts.get(name);
    // A failed refresh or an answer without windows does not make the last observation newer.
    if previous == Some(&account)
        || matches!((previous, &account), (Some(Account::Subscription(Some(_))), Account::Subscription(None)))
    {
        return;
    }
    if let Account::Subscription(Some(p)) = &account {
        let owner = store.owners.entry(p.kind.clone()).or_insert_with(|| name.to_string());
        if owner != name {
            owner.clear();
        }
    }
    match (store.accounts.get_mut(name), account) {
        (Some(Account::Subscription(Some(old))), Account::Subscription(Some(new))) => old.merge(new),
        (_, account) => {
            store.accounts.insert(name.to_string(), account);
        }
    }
    CHANGED.notify_one();
}

/// Keeps a reading on top of what is known of that plan.
pub fn record(mut u: PlanUsage) {
    // A later response may update just one slot. Keep when *each* slot was seen.
    for meter in &mut u.meters {
        meter.observed_at.get_or_insert(u.seen);
    }
    {
        let mut s = STORE.lock().unwrap_or_else(|e| e.into_inner());
        match s.plans.get_mut(&u.kind) {
            Some(old) => old.merge(u),
            None => {
                let mut u = u;
                u.meters.sort_by_key(|m| slot_rank(&m.slot));
                s.plans.insert(u.kind.clone(), u);
            }
        }
    }
    CHANGED.notify_one();
}

/// The latest reading of the plan `kind` (`codex`, `copilot`).
pub fn get(kind: &str) -> Option<PlanUsage> {
    STORE.lock().unwrap_or_else(|e| e.into_inner()).plans.get(kind).cloned()
}

/// Every reading kept, plans first.
pub fn all() -> Vec<PlanUsage> {
    let mut v: Vec<PlanUsage> = STORE.lock().unwrap_or_else(|e| e.into_inner()).plans.values().cloned().collect();
    v.sort_by_key(PlanUsage::is_limits);
    v
}

/// The host of a URL: the key of the rate limits it answers with.
pub fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default()
}

/// Takes the plan figures and the rate limits out of the headers of a response of `url`, if it had any.
pub fn record_headers(url: &str, h: &HeaderMap) {
    let now = auth::now() as i64;
    let limits = limits_from_headers(&host_of(url), h, now);
    for u in [codex_from_headers(h, now), copilot_from_header(h, now), limits].into_iter().flatten() {
        record(u);
    }
}

/// Takes the plan figures out of a stream event, if it is one.
pub fn record_event(v: &Value) {
    if let Some(u) = codex_from_event(v, auth::now() as i64) {
        record(u);
    }
}

/// What is known of the plan of `cfg`'s login, else of the rate limits its host reported.
pub fn reading_for(cfg: &ProviderConfig) -> Option<PlanUsage> {
    kind_of(cfg).and_then(get).or_else(|| get(&format!("{LIMITS}{}", host_of(&cfg.base_url))))
}

/// Which plan a provider's login opens, if it is one that can be read.
pub fn kind_of(cfg: &ProviderConfig) -> Option<&'static str> {
    match cfg.login.as_deref()? {
        "codex" | "chatgpt" => Some(CODEX),
        "copilot" => Some(COPILOT),
        "xai" => Some(XAI),
        "claude" => Some(CLAUDE),
        _ => None,
    }
}

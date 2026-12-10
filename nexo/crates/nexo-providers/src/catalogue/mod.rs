//! The models.dev catalogue: an open dataset of providers and models with
//! prices per million tokens and context/output limits (the one OpenCode
//! reads). Fetched once, cached on disk for a day, refreshed in the
//! background when stale; a request is never held for it.
//!
//! The file is `{ "<provider>": { "name", "models": { "<model>": { "name",
//! "cost": { "input", "output", "cache_read", "cache_write" }, "limit":
//! { "context", "output" } } } } }`; anything else in it is ignored.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use nexo_core::{ErrorKind, LongTier, Pricing, ProviderError};

mod cache;
mod entry;
mod matching;
/// The wire shape of the dataset, read straight into small structs. Every leaf tolerates a wrong type
/// (it reads as absent) and a wrongly shaped object is skipped, as the old `Value` walk did.
mod raw;
#[cfg(test)]
mod tests;

pub use cache::*;
pub use entry::looks_like_non_chat;
use entry::*;
use matching::*;

pub const URL: &str = "https://models.dev/api.json";
/// Experimental v2.0 provider-sharded catalogue endpoints (fetched per configured provider with v1 fallback).
pub const V2_INDEX_URL: &str = "https://models.dev/experimental/v2.0/index.json";
pub const V2_PROVIDER_PREFIX: &str = "https://models.dev/experimental/v2.0/providers/";
/// A cached file older than this is refreshed (in the background).
pub const MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// What the catalogue says about one model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub name: Option<String>,
    pub pricing: Option<Pricing>,
    pub context: Option<u32>,
    pub output: Option<u32>,
    /// The model reasons, calls tools, reads images (models.dev `reasoning`, `tool_call`, `modalities.input`).
    pub reasoning: Option<bool>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    /// The model answers in text (models.dev `modalities.output`); None when the catalogue does not say.
    pub text_out: Option<bool>,
    /// models.dev `release_date` (`2026-09-21`), to put the newest first.
    pub released: Option<String>,
    /// models.dev `status = "deprecated"`.
    pub retired: bool,
}

/// Providers (by their models.dev id) and their models.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalogue {
    pub providers: BTreeMap<String, BTreeMap<String, Entry>>,
}

/// Subscription presets that serve the models of an API provider: nexo preset -> models.dev id.
const PARENTS: &[(&str, &str)] = &[("codex", "openai")];

/// The preset name a models.dev provider id maps to.
pub fn preset_name(id: &str) -> &str {
    crate::vendors::VENDORS.iter().find(|v| v.catalogue_ids.contains(&id)).map(|v| v.id).unwrap_or(id)
}

/// The models.dev ids that map to a preset name (the name itself first).
pub fn catalogue_ids(preset: &str) -> Vec<String> {
    let mut out = vec![preset.to_string()];
    for v in crate::vendors::VENDORS.iter().filter(|v| v.id == preset) {
        out.extend(v.catalogue_ids.iter().filter(|c| **c != preset).map(|c| c.to_string()));
    }
    out
}

impl Catalogue {
    /// Parses the dataset. Models without a price keep `pricing: None`.
    pub fn parse(text: &str) -> Result<Catalogue, String> {
        // Typed, so the 6 MB file is never built into a `Value` tree (that cost about 55 ms and 60 MB at every
        // start); every leaf is tolerant of a wrong type, as the dataset is not ours to keep clean.
        let root: BTreeMap<String, raw::Obj<raw::Provider>> =
            serde_json::from_str(text).map_err(|e| format!("not a JSON object: {e}"))?;
        let mut providers = BTreeMap::new();
        for (pid, p) in root {
            let Some(models) = p.0.and_then(|p| p.models.0) else { continue };
            let out = models.into_iter().map(|(mid, m)| (mid, entry_of(m.0.unwrap_or_default()))).collect();
            providers.insert(pid, out);
        }
        if providers.is_empty() {
            return Err("the catalogue has no providers".into());
        }
        Ok(Catalogue { providers })
    }

    /// Parses one v2.0 per-provider shard (either `{ "models": { ... } }` or `{ "<id>": { "models": { ... } } }`).
    pub fn parse_provider_shard(provider_id: &str, text: &str) -> Result<BTreeMap<String, Entry>, String> {
        if let Ok(p) = serde_json::from_str::<raw::Provider>(text) {
            if let Some(models) = p.models.0 {
                let out: BTreeMap<String, Entry> =
                    models.into_iter().map(|(mid, m)| (mid, entry_of(m.0.unwrap_or_default()))).collect();
                if !out.is_empty() {
                    return Ok(out);
                }
            }
        }
        let mut root: BTreeMap<String, raw::Obj<raw::Provider>> =
            serde_json::from_str(text).map_err(|e| format!("not a v2 provider shard: {e}"))?;
        if let Some(models) = root.remove(provider_id).and_then(|p| p.0).and_then(|p| p.models.0) {
            let out: BTreeMap<String, Entry> =
                models.into_iter().map(|(mid, m)| (mid, entry_of(m.0.unwrap_or_default()))).collect();
            if !out.is_empty() {
                return Ok(out);
            }
        }
        Err(format!("v2 shard for `{provider_id}` has no models"))
    }

    /// The entry for `model` under the nexo provider `preset` (its models.dev
    /// ids are tried, then every provider, exact id first, then the longest
    /// id that is a prefix of the model or that the model is a prefix of:
    /// `gpt-5-2026-01-01` finds `gpt-5`, `deepseek-chat` finds
    /// `deepseek-chat-v3` only when nothing better exists). A prefix that
    /// several longer ids share (`gemini-2.5` for `-flash` and `-pro`) gives
    /// the smallest window of them and a price only when they all agree on it;
    /// a reseller's price for the same model is kept only when the other vendors agree with it. The
    /// entry is a copy because the price may be taken off it.
    pub fn lookup(&self, preset: &str, model: &str) -> Option<Entry> {
        let model = model.trim();
        for id in catalogue_ids(preset) {
            if let Some(models) = self.providers.get(&id) {
                if let Some(e) = models.get(model) {
                    return Some(e.clone());
                }
            }
        }
        for id in catalogue_ids(preset) {
            if let Some(models) = self.providers.get(&id) {
                if let Some(e) = fuzzy(models, model) {
                    return Some(e);
                }
            }
        }
        // the same model under another vendor (an OpenAI-compatible server, a gateway)
        self.elsewhere(preset, model).or_else(|| self.after_prefix(preset, model))
    }

    /// A model a reseller names with a prefix of its own (`nan-gpt-5`, `acme/proxy-gpt-5`): the id
    /// after the first `-`, found exactly under the preset or another vendor, gives its name and
    /// window and nothing else. Model-family prefixes (`o4-mini`, `gpt-5`, `claude-sonnet`) and
    /// generic tier suffixes (`*-mini`, `*-auto`, `*-pro`, `*-beam`) are never stripped so unrelated
    /// models cannot collide with single-token ids in the catalogue.
    fn after_prefix(&self, preset: &str, model: &str) -> Option<Entry> {
        let bare = model.rsplit('/').next().unwrap_or(model);
        let (head, rest) = bare.split_once('-')?;
        let head_low = head.to_ascii_lowercase();
        if matches!(
            head_low.as_str(),
            "o1" | "o3"
                | "o4"
                | "o5"
                | "gpt"
                | "claude"
                | "gemini"
                | "deepseek"
                | "llama"
                | "qwen"
                | "grok"
                | "mistral"
                | "glm"
                | "kimi"
                | "minimax"
                | "command"
                | "nova"
                | "sonar"
                | "phi"
                | "gemma"
                | "codestral"
                | "pixtral"
                | "ministral"
                | "devstral"
                | "mixtral"
                | "nemotron"
                | "ernie"
                | "yi"
                | "step"
                | "jamba"
        ) {
            return None;
        }
        let rest_low = rest.to_ascii_lowercase();
        if rest.len() < 4
            || matches!(
                rest_low.as_str(),
                "mini"
                    | "nano"
                    | "pro"
                    | "flash"
                    | "lite"
                    | "fast"
                    | "auto"
                    | "base"
                    | "chat"
                    | "code"
                    | "coder"
                    | "max"
                    | "plus"
                    | "turbo"
                    | "ultra"
                    | "custom"
                    | "beam"
                    | "echo"
                    | "sonar"
                    | "small"
                    | "medium"
                    | "large"
                    | "preview"
                    | "latest"
                    | "free"
                    | "beta"
                    | "alpha"
                    | "reasoning"
                    | "thinking"
                    | "instruct"
                    | "vision"
                    | "audio"
                    | "realtime"
                    | "search"
                    | "deep"
                    | "research"
            )
        {
            return None;
        }
        let exact = catalogue_ids(preset).iter().find_map(|id| self.providers.get(id)?.get(rest).cloned());
        let e = exact.or_else(|| self.elsewhere(preset, rest))?;
        Some(Entry { name: e.name, context: e.context, ..Entry::default() })
    }

    /// The model under the other providers: the preset's parent API first
    /// (`codex` -> `openai`), else the entry with the smallest window (the safe
    /// one; an entry with a window beats one without), ties by provider id.
    /// The window is that entry's, but its price is kept only when every other
    /// vendor that lists the id has the same one: resellers price the same
    /// model differently, and a wrong price counts against the spend limit.
    fn elsewhere(&self, preset: &str, model: &str) -> Option<Entry> {
        let bare = model.rsplit('/').next().unwrap_or(model);
        fn pick<'a>(m: &'a BTreeMap<String, Entry>, model: &str, bare: &str) -> Option<&'a Entry> {
            m.get(model).or_else(|| m.get(bare))
        }
        if let Some(parent) = PARENTS.iter().find(|(p, _)| *p == preset).map(|(_, a)| *a) {
            if let Some(e) = self.providers.get(parent).and_then(|m| pick(m, model, bare)) {
                return Some(e.clone());
            }
        }
        let smallest = |id: &str| {
            let holders: Vec<&Entry> = self.providers.values().filter_map(|m| m.get(id)).collect();
            (!holders.is_empty()).then(|| narrowest(&holders))
        };
        smallest(model).or_else(|| smallest(bare))
    }

    /// Every model known under a preset, with its entry.
    pub fn models_of(&self, preset: &str) -> Vec<(String, Entry)> {
        let mut out = Vec::new();
        for id in catalogue_ids(preset) {
            if let Some(models) = self.providers.get(&id) {
                for (k, v) in models {
                    out.push((k.clone(), v.clone()));
                }
            }
        }
        out
    }

    /// The chat models under a preset, newest first (images, video, speech, embeddings and retired
    /// models left out).
    pub fn chat_models_of(&self, preset: &str) -> Vec<String> {
        let mut all: Vec<(String, Entry)> = self
            .models_of(preset)
            .into_iter()
            .filter(|(id, e)| {
                !e.retired && e.output != Some(0) && e.text_out != Some(false) && !looks_like_non_chat(id)
            })
            .collect();
        all.sort_by(|(ia, a), (ib, b)| b.released.cmp(&a.released).then_with(|| ib.cmp(ia)));
        all.into_iter().map(|(id, _)| id).collect()
    }

    /// Whether `model` is a chat model of `preset`: what the catalogue says of it when it knows it, else its id.
    pub fn is_chat(&self, preset: &str, model: &str) -> bool {
        let exact = catalogue_ids(preset).into_iter().find_map(|id| self.providers.get(&id).and_then(|m| m.get(model)));
        match exact {
            Some(e) => !e.retired && e.output != Some(0) && e.text_out != Some(false) && !looks_like_non_chat(model),
            None => !looks_like_non_chat(model),
        }
    }

    /// The model ids under a preset (for suggestions).
    pub fn model_names(&self, preset: &str) -> Vec<String> {
        self.models_of(preset).into_iter().map(|(k, _)| k).collect()
    }
}

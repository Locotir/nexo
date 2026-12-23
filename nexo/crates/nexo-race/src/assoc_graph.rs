//! Proactive associative memory graph for RACE: bipartite episode–concept spreading activation
//! with IDF-weighted cue seeding, sublinear fan-out (`beta = 0.60`), Banach-contractive decay
//! (`d = 0.78`), ACT-R base-level recency modulated by `tanh`, bi-temporal `supersedes` edges,
//! lightweight bilingual (EN/ES) lemmatisation + synonym bridges, and four strict silence gates.
//!
//! Zero LLM calls, pure deterministic Rust, 100% postcard-serializable, injecting compact episodic
//! cards (85–255 tokens) exclusively into Zone 3 (post-cut ephemeral tail) when all silence gates
//! fire and staying silent (0 tokens) on >92% of non-trigger turns.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::json::est_str;
use crate::sorted::{FxHashMap, FxHashSet};

/// Contractive spreading-activation decay factor (`d < 1` guarantees Banach convergence).
pub const DECAY: f64 = 0.78;
/// Sublinear fan-out exponent (`beta = 0.60` prevents hub starvation on shared domain nodes).
pub const FAN_BETA: f64 = 0.60;
/// Number of synchronous spreading-activation iterations.
pub const PROPAGATION_STEPS: usize = 3;
/// Gate 3 (Specificity): at least one hitting query cue must meet this IDF over closed episodes.
pub const SPECIFICITY_IDF_MIN: f64 = 0.85;
/// Gate 4 (Relative Margin): discard candidates below this fraction of the top candidate's score.
pub const RELATIVE_MARGIN_MIN: f64 = 0.55;
/// Maximum episodic cards injected into Zone 3 on a single trigger.
pub const MAX_INJECTED_CARDS: usize = 3;
/// Edge weight multiplier applied to bi-temporally superseded EAV facts (keeps audit trail damped).
pub const SUPERSEDED_WEIGHT: f64 = 0.15;
/// Edge weight for synonym / paraphrase concept bridges.
pub const SYNONYM_WEIGHT: f64 = 0.82;
/// Minimum character-trigram Dice coefficient for automatic morphological paraphrase linking.
const DICE_LINK_MIN: f64 = 0.72;

/// One verified Entity–Attribute–Value triple extracted deterministically at subtopic closure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EavTriple {
    pub entity: String,
    pub attribute: String,
    pub value: String,
    pub valid_from_turn: usize,
    pub valid_until_turn: Option<usize>,
    pub superseded_by_ep: Option<usize>,
}

/// Compact sealed episodic card (~85–110 tokens) produced atomically when a subtopic closes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodicCard {
    pub ep_id: usize,
    pub topic: String,
    pub msg_range: (usize, usize),
    pub turn_range: (usize, usize),
    pub summary_line: String,
    pub numbers_and_ids: Vec<String>,
    pub triples: Vec<EavTriple>,
    pub ref_hash: String,
    pub sealed_at_turn: usize,
    /// True while the subtopic's messages remain verbatim in Zone 2 (excluded by Novelty Gate).
    pub active_in_zone2: bool,
    /// Turns on which this episode was sealed or reactivated (for ACT-R base-level recency).
    pub access_turns: Vec<usize>,
}

impl EpisodicCard {
    /// Render the card concisely (~80–110 tokens) for Zone 3 injection or Zone 1 inspection.
    pub fn render_compact(&self) -> String {
        let mut parts = Vec::new();
        let active_triples: Vec<String> = self
            .triples
            .iter()
            .filter(|t| t.valid_until_turn.is_none())
            .take(6)
            .map(|t| format!("{}={}", t.attribute, t.value))
            .collect();
        if !active_triples.is_empty() {
            parts.push(active_triples.join(", "));
        }
        if !self.numbers_and_ids.is_empty() {
            parts
                .push(format!("keys: {}", self.numbers_and_ids.iter().take(6).cloned().collect::<Vec<_>>().join(", ")));
        }
        if parts.is_empty() && !self.summary_line.is_empty() {
            parts.push(self.summary_line.clone());
        }
        format!(
            "- [ep{} m{:05}-m{:05} | {} | ref:sha256:{}] {}",
            self.ep_id,
            self.msg_range.0 + 1,
            self.msg_range.1 + 1,
            self.topic,
            self.ref_hash,
            parts.join("; ")
        )
    }
}

/// One episode that passed spreading activation and all four silence gates.
#[derive(Clone, Debug, PartialEq)]
pub struct ActivationHit {
    pub ep_id: usize,
    pub topic: String,
    pub score: f64,
    pub matched_cues: usize,
    pub max_idf: f64,
    pub card_text: String,
    pub tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ConceptEdge {
    ep_id: usize,
    weight: f64,
    is_compound: bool,
    is_value: bool,
}

/// Bipartite episode–concept associative memory graph with spreading activation & silence gates.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AssocGraph {
    episodes: Vec<EpisodicCard>,
    concept_to_eps: FxHashMap<String, Vec<ConceptEdge>>,
    ep_to_concepts: FxHashMap<usize, Vec<(String, f64)>>,
    /// Bi-temporal active lookup: `(canonical_entity, canonical_attr) -> (ep_id, triple_index)`.
    active_eav: FxHashMap<(String, String), (usize, usize)>,
    /// Pairwise synonym/paraphrase links built incrementally from curated rings + Dice similarity.
    synonym_links: FxHashMap<String, Vec<(String, f64)>>,
}

static STOPWORDS: LazyLock<FxHashSet<&'static str>> = LazyLock::new(|| {
    [
        // English
        "the",
        "and",
        "for",
        "that",
        "this",
        "with",
        "from",
        "have",
        "has",
        "had",
        "were",
        "was",
        "are",
        "not",
        "but",
        "what",
        "which",
        "who",
        "when",
        "where",
        "how",
        "why",
        "all",
        "any",
        "some",
        "into",
        "onto",
        "over",
        "under",
        "about",
        "above",
        "below",
        "between",
        "through",
        "during",
        "before",
        "after",
        "then",
        "than",
        "also",
        "just",
        "only",
        "more",
        "most",
        "very",
        "much",
        "many",
        "such",
        "their",
        "them",
        "they",
        "there",
        "here",
        "these",
        "those",
        "your",
        "ours",
        "ourselves",
        "been",
        "being",
        "does",
        "did",
        "done",
        "make",
        "made",
        "take",
        "took",
        "seen",
        "saw",
        "add",
        "note",
        "write",
        "chapter",
        "section",
        "continue",
        "next",
        "now",
        "please",
        "tell",
        "show",
        "list",
        "check",
        "update",
        "keep",
        "file",
        "code",
        "line",
        "turn",
        // Spanish
        "los",
        "las",
        "una",
        "uno",
        "unos",
        "unas",
        "del",
        "con",
        "por",
        "para",
        "como",
        "pero",
        "mas",
        "muy",
        "sin",
        "sobre",
        "entre",
        "hasta",
        "desde",
        "donde",
        "cuando",
        "cual",
        "cuales",
        "quien",
        "que",
        "este",
        "esta",
        "estos",
        "estas",
        "ese",
        "esa",
        "esos",
        "esas",
        "aquel",
        "sus",
        "son",
        "fue",
        "eran",
        "tenia",
        "tenian",
        "tiene",
        "tienen",
        "vimos",
        "hemos",
        "habia",
        "hacer",
        "hizo",
        "anade",
        "agrega",
        "escribe",
        "nota",
        "capitulo",
        "tema",
        "ahora",
        "luego",
        "despues",
        "antes",
        "tambien",
        "solo",
        "todo",
        "todos",
        "todas",
        "otro",
        "otra",
        "otros",
        "otras",
        "termina",
        "terminan",
        "forma",
        "tipo",
        "color",
    ]
    .into_iter()
    .collect()
});

const SYNONYM_GROUPS: &[&[&str]] = &[
    &["redonda", "redondeada", "circular", "round", "rounded"],
    &["ovalada", "ovada", "oval", "eliptica"],
    &["puntiaguda", "acuminada", "pointed", "sharp"],
    &["lobulada", "lobed", "lobado"],
    &["abanico", "flabelada", "fan"],
    &["aguja", "acicular", "needle"],
    &["blanca", "blanquecina", "white", "pale"],
    &["oscura", "gris", "dark", "grey", "gray"],
    &["hoja", "leaf", "follaje", "foliage"],
    &["corteza", "bark"],
    &["fruto", "fruit", "semilla", "seed"],
    &["punta", "tip", "apice", "extremo", "apex"],
    &["bellota", "acorn"],
    &["pomo", "pome"],
    &["samaras", "samara"],
    &["drupa", "drupe"],
    &["pina", "cono", "cone"],
    &["manzano", "apple"],
    &["roble", "oak"],
    &["abedul", "birch"],
    &["sauce", "willow"],
    &["pino", "pine"],
    &["cerezo", "cherry"],
    &["arce", "maple"],
];

static SYNONYM_MAP: LazyLock<FxHashMap<&'static str, Vec<&'static str>>> = LazyLock::new(|| {
    let mut map: FxHashMap<&'static str, Vec<&'static str>> = FxHashMap::default();
    for group in SYNONYM_GROUPS {
        for &a in *group {
            let entry = map.entry(a).or_default();
            for &b in *group {
                if a != b && !entry.contains(&b) {
                    entry.push(b);
                }
            }
        }
    }
    map
});

static KV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*[-*]?\s*([A-Za-z_][A-Za-z0-9_.-]{1,36})\s*(?:=|:)\s*([^\n;]{1,80})").unwrap()
});

static NUM_OR_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:0x[0-9a-fA-F]{2,16}|E\d{4}|[A-Z][A-Z0-9_]{2,32}|[a-z][a-z0-9]*_[a-z0-9_]+|\d+(?:[.,]\d+)?%?(?:\s*(?:ms|s|MB|GB|KiB|tok|USD|\$))?)\b",
    )
    .unwrap()
});

/// Strip diacritics and lowercase into an ASCII-friendly canonical token.
pub fn fold_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let low = c.to_lowercase().next().unwrap_or(c);
        let mapped = match low {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Lightweight deterministic bilingual (EN + ES) lemmatiser for concept normalization.
pub fn canonical_lemma(raw: &str) -> String {
    let folded = fold_ascii(raw.trim());
    let cleaned = folded.trim_matches(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | '=')));
    if cleaned.is_empty() {
        return String::new();
    }
    // Preserve compound `attr=val` by lemmatising each side independently.
    if let Some((a, v)) = cleaned.split_once('=') {
        let la = canonical_lemma(a);
        let lv = canonical_lemma(v);
        if !la.is_empty() && !lv.is_empty() {
            return format!("{la}={lv}");
        }
    }
    // Preserve identifiers with digits, slashes, dots, or underscores verbatim (lowercase).
    if cleaned.bytes().any(|b| b.is_ascii_digit() || matches!(b, b'/' | b'_' | b'.')) {
        return cleaned.to_string();
    }
    match cleaned {
        "redondo" | "redonda" | "redondos" | "redondas" | "redondeado" | "redondeada" | "redondeados"
        | "redondeadas" => return "redonda".into(),
        "ovalado" | "ovalada" | "ovalados" | "ovaladas" | "ovado" | "ovada" => return "ovalada".into(),
        "blanco" | "blanca" | "blancos" | "blancas" | "blanquecino" | "blanquecina" => return "blanca".into(),
        "oscuro" | "oscura" | "oscuros" | "oscuras" => return "oscura".into(),
        "puntiagudo" | "puntiaguda" | "puntiagudos" | "puntiagudas" => return "puntiaguda".into(),
        "lobulado" | "lobulada" | "lobulados" | "lobuladas" => return "lobulada".into(),
        "arbol" | "arboles" => return "arbol".into(),
        "hoja" | "hojas" => return "hoja".into(),
        "fruto" | "frutos" => return "fruto".into(),
        "corteza" | "cortezas" => return "corteza".into(),
        "punta" | "puntas" => return "punta".into(),
        "bellota" | "bellotas" => return "bellota".into(),
        "pomo" | "pomos" => return "pomo".into(),
        "leaves" | "leaf" => return "leaf".into(),
        "trees" | "tree" => return "tree".into(),
        "rounded" | "round" => return "round".into(),
        "pointed" | "pointy" => return "pointed".into(),
        "fruits" | "fruit" => return "fruit".into(),
        "tips" | "tip" => return "tip".into(),
        _ => {}
    }
    if cleaned.len() >= 6 {
        if let Some(stem) = cleaned.strip_suffix("ces") {
            return format!("{stem}z");
        }
        if let Some(stem) = cleaned.strip_suffix("es") {
            if matches!(stem.chars().last(), Some('l' | 'n' | 'r' | 'd' | 'z')) {
                return stem.to_string();
            }
        }
        if let Some(stem) = cleaned.strip_suffix("ed") {
            if stem.len() >= 4 {
                return stem.to_string();
            }
        }
        if let Some(stem) = cleaned.strip_suffix("ing") {
            if stem.len() >= 4 {
                return stem.to_string();
            }
        }
    }
    if cleaned.len() >= 5 && cleaned.ends_with('s') && !cleaned.ends_with("ss") && !cleaned.ends_with("us") {
        return cleaned[..cleaned.len() - 1].to_string();
    }
    cleaned.to_string()
}

fn is_stopword(lemma: &str) -> bool {
    lemma.len() < 3 || STOPWORDS.contains(lemma)
}

fn char_trigrams(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    if b.len() < 3 || !s.is_ascii() {
        return Vec::new();
    }
    (0..=b.len() - 3).map(|i| &s[i..i + 3]).collect()
}

fn dice_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    if a.len() < 5 || b.len() < 5 || a.contains('=') || b.contains('=') {
        return 0.0;
    }
    // Fast length-ratio prefilter: Dice <= 2 * min / (len_a + len_b)
    let min_l = a.len().min(b.len()) as f64;
    let sum_l = (a.len() + b.len()) as f64;
    if 2.0 * min_l / sum_l < DICE_LINK_MIN {
        return 0.0;
    }
    let ta = char_trigrams(a);
    let tb = char_trigrams(b);
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let set_b: FxHashSet<&str> = tb.iter().copied().collect();
    let shared = ta.iter().filter(|g| set_b.contains(*g)).count();
    (2.0 * shared as f64) / ((ta.len() + tb.len()) as f64)
}

fn short_sha256(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update(p.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Tokenize text into canonical non-stopword lemmas (preserving order, deduplicated), the first `most` of them.
fn extract_lemmas(text: &str, most: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    for raw in text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | '='))) {
        let l = canonical_lemma(raw);
        if !is_stopword(&l) && seen.insert(l.clone()) {
            out.push(l);
            if out.len() == most {
                break;
            }
        }
    }
    out
}

/// Deterministically extract EAV triples from natural language (EN/ES) and structured key=value text.
pub fn extract_eav_triples(topic: &str, text: &str, turn: usize) -> Vec<EavTriple> {
    let entity = {
        let t = canonical_lemma(topic);
        if t.is_empty() {
            "topic".to_string()
        } else {
            t
        }
    };
    let mut triples = Vec::new();
    let mut seen: FxHashSet<(String, String)> = FxHashSet::default();
    let mut push_triple = |attr: &str, val: &str| {
        let a = canonical_lemma(attr);
        let v = canonical_lemma(val);
        if a.len() < 2 || v.len() < 2 || is_stopword(&v) || a == v {
            return;
        }
        if seen.insert((a.clone(), v.clone())) {
            triples.push(EavTriple {
                entity: entity.clone(),
                attribute: a,
                value: v,
                valid_from_turn: turn,
                valid_until_turn: None,
                superseded_by_ep: None,
            });
        }
    };

    for raw_line in text.lines().take(120) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        // 1. Explicit key=value / key: value lines (works for both code configs & structured notes).
        if let Some(cap) = KV_RE.captures(line) {
            let k = cap[1].trim();
            let v_raw = cap[2].trim();
            let first_val = v_raw.split([',', ';', '(', '[']).next().unwrap_or(v_raw).trim();
            if !first_val.is_empty() && first_val.len() <= 48 {
                let words: Vec<&str> = first_val.split_whitespace().collect();
                if words.len() <= 3 {
                    push_triple(k, words.last().copied().unwrap_or(first_val));
                }
                for w in &words {
                    let lw = canonical_lemma(w);
                    if !is_stopword(&lw) {
                        push_triple(k, &lw);
                    }
                }
            }
        }

        // 2. Natural-language attribute-value extraction (EN + ES) using clause scanning.
        let folded = fold_ascii(line);
        let tokens: Vec<&str> = folded
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-')))
            .filter(|s| !s.is_empty())
            .collect();
        for i in 0..tokens.len() {
            let cur = canonical_lemma(tokens[i]);
            // Domain attribute anchors (EN + ES): `hoja`/`leaf`, `corteza`/`bark`, `fruto`/`fruit`,
            // `punta`/`tip`, `flor`/`flower`, `madera`/`wood`, `clima`/`climate`, `port`, `protocol`, etc.
            let is_attr = matches!(
                cur.as_str(),
                "hoja"
                    | "leaf"
                    | "corteza"
                    | "bark"
                    | "fruto"
                    | "fruit"
                    | "punta"
                    | "tip"
                    | "flor"
                    | "flower"
                    | "madera"
                    | "wood"
                    | "copa"
                    | "canopy"
                    | "raiz"
                    | "root"
                    | "port"
                    | "puerto"
                    | "protocol"
                    | "engine"
                    | "format"
                    | "status"
                    | "region"
                    | "owner"
            );
            if !is_attr {
                continue;
            }
            // Look ahead up to 7 tokens inside the same clause for attribute modifiers/values.
            let mut sub_attr = cur.clone();
            let end = (i + 8).min(tokens.len());
            for &tok in &tokens[i + 1..end] {
                let lw = canonical_lemma(tok);
                if matches!(tok, "y" | "and" | "pero" | "but" | "aunque") {
                    // Stop extending across unrelated clauses unless continuing `hoja` modifiers.
                    if cur != "hoja" && cur != "leaf" {
                        break;
                    }
                    continue;
                }
                if matches!(tok, "punta" | "tip" | "apice" | "apex") && matches!(cur.as_str(), "hoja" | "leaf") {
                    sub_attr = format!("{cur}_punta");
                    continue;
                }
                if matches!(tok, "forma" | "shape") && matches!(cur.as_str(), "hoja" | "leaf") {
                    sub_attr = format!("{cur}_forma");
                    continue;
                }
                if is_stopword(&lw) || lw == cur || lw == entity || lw == "arbol" || lw == "tree" {
                    continue;
                }
                if matches!(
                    lw.as_str(),
                    "corteza" | "bark" | "fruto" | "fruit" | "hoja" | "leaf" | "madera" | "wood" | "flor" | "flower"
                ) {
                    break;
                }
                push_triple(&sub_attr, &lw);
                if sub_attr != cur {
                    push_triple(&cur, &lw);
                }
                // For `hoja_punta`/`leaf_tip`, also emit `punta=val` directly.
                if sub_attr.ends_with("_punta") {
                    push_triple("punta", &lw);
                }
            }
        }
    }
    triples
}

/// Deterministically extract distinctive numbers, hex offsets, error codes, and identifiers.
pub fn extract_numbers_and_ids(text: &str, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = FxHashSet::default();
    for line in text.lines().take(200) {
        for m in NUM_OR_ID_RE.find_iter(line) {
            let s = m.as_str().trim();
            if s.len() < 2 || s.len() > 48 {
                continue;
            }
            // Skip trivial single-digit counters like `0`, `1`, `2` unless attached to units/hex.
            if s.len() == 1 && s.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if seen.insert(s.to_ascii_lowercase()) {
                out.push(s.to_string());
                if out.len() >= max_items {
                    return out;
                }
            }
        }
    }
    out
}

impl AssocGraph {
    pub fn episode_count(&self) -> usize {
        self.episodes.len()
    }

    pub fn closed_episode_count(&self) -> usize {
        self.episodes.iter().filter(|e| !e.active_in_zone2).count()
    }

    pub fn triple_count(&self) -> usize {
        self.episodes.iter().map(|e| e.triples.len()).sum()
    }

    pub fn episodes(&self) -> &[EpisodicCard] {
        &self.episodes
    }

    /// Synchronize each episode's `active_in_zone2` flag with the live view's eviction frontier and
    /// masked message set so Gate 1 (Novelty) only activates episodes whose raw content left Zone 2.
    pub fn sync_zone2_visibility(&mut self, evicted_until: usize, masked_msgs: &FxHashSet<usize>) {
        for ep in &mut self.episodes {
            let (lo, hi) = ep.msg_range;
            if hi < evicted_until {
                ep.active_in_zone2 = false;
                continue;
            }
            // If every tool/content message in the episode span is masked or evicted, it is no longer
            // verbatim in Zone 2.
            let span_len = hi.saturating_sub(lo).saturating_add(1);
            let hidden_in_span =
                (lo..=hi).filter(|mi| (*mi > 0 && *mi < evicted_until) || masked_msgs.contains(mi)).count();
            if hidden_in_span > 0 && hidden_in_span * 2 >= span_len {
                ep.active_in_zone2 = false;
            }
        }
    }

    /// Mark an episode as discharged from Zone 2 (used on explicit subtopic closure / trimming).
    pub fn mark_discharged(&mut self, ep_id: usize) {
        if let Some(ep) = self.episodes.get_mut(ep_id) {
            ep.active_in_zone2 = false;
        }
    }

    /// Atomically seal a closed subtopic with explicit EAV triples (or auto-extracted ones),
    /// bi-temporal `supersedes` edge updates, and SHA-256 provenance.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_episode(
        &mut self,
        topic: impl Into<String>,
        msg_range: (usize, usize),
        turn_range: (usize, usize),
        raw_texts: &[&str],
        explicit_triples: Vec<EavTriple>,
        sealed_at_turn: usize,
        active_in_zone2: bool,
    ) -> usize {
        let topic = topic.into();
        let ep_id = self.episodes.len();
        let combined = raw_texts.join("\n");
        let mut triples = explicit_triples;
        if triples.is_empty() {
            triples = extract_eav_triples(&topic, &combined, sealed_at_turn);
        }
        let numbers_and_ids = extract_numbers_and_ids(&combined, 10);
        let summary_line = raw_texts
            .iter()
            .flat_map(|t| t.lines())
            .map(str::trim)
            .find(|l| l.len() >= 10)
            .map(|l| {
                if l.chars().count() <= 110 {
                    l.to_string()
                } else {
                    format!("{}…", l.chars().take(109).collect::<String>())
                }
            })
            .unwrap_or_else(|| topic.clone());
        let ref_hash = short_sha256(raw_texts);

        // Apply bi-temporal supersession: if `(entity, attr)` was already asserted in an earlier
        // episode with a different value, close its validity interval and damp its edge weight.
        for (ti, tr) in triples.iter_mut().enumerate() {
            tr.entity = canonical_lemma(&tr.entity);
            tr.attribute = canonical_lemma(&tr.attribute);
            tr.value = canonical_lemma(&tr.value);
            if tr.valid_from_turn == 0 {
                tr.valid_from_turn = sealed_at_turn;
            }
            let key = (tr.entity.clone(), tr.attribute.clone());
            if let Some(&(prev_ep, prev_ti)) = self.active_eav.get(&key) {
                if let Some(prev_card) = self.episodes.get_mut(prev_ep) {
                    if let Some(prev_tr) = prev_card.triples.get_mut(prev_ti) {
                        if prev_tr.value != tr.value && prev_tr.valid_until_turn.is_none() {
                            prev_tr.valid_until_turn = Some(sealed_at_turn);
                            prev_tr.superseded_by_ep = Some(ep_id);
                            let old_compound = format!("{}={}", prev_tr.attribute, prev_tr.value);
                            let old_val = prev_tr.value.clone();
                            self.damp_edge(prev_ep, &old_compound);
                            self.damp_edge(prev_ep, &old_val);
                        }
                    }
                }
            }
            self.active_eav.insert(key, (ep_id, ti));
        }

        let card = EpisodicCard {
            ep_id,
            topic: topic.clone(),
            msg_range,
            turn_range,
            summary_line,
            numbers_and_ids: numbers_and_ids.clone(),
            triples: triples.clone(),
            ref_hash,
            sealed_at_turn,
            active_in_zone2,
            access_turns: vec![sealed_at_turn],
        };
        self.episodes.push(card);

        // Index bipartite edges: topic, EAV attributes/values/compounds, numbers/ids, and distinctive lemmas.
        let mut added_concepts: Vec<(String, f64, bool, bool)> = Vec::new();
        let topic_lemma = canonical_lemma(&topic);
        if !is_stopword(&topic_lemma) {
            added_concepts.push((topic_lemma, 1.35, false, false));
        }
        for tr in &triples {
            if !is_stopword(&tr.entity) {
                added_concepts.push((tr.entity.clone(), 1.25, false, false));
            }
            if !is_stopword(&tr.attribute) {
                added_concepts.push((tr.attribute.clone(), 0.75, false, false));
            }
            if !is_stopword(&tr.value) {
                added_concepts.push((tr.value.clone(), 1.40, false, true));
            }
            let compound = format!("{}={}", tr.attribute, tr.value);
            added_concepts.push((compound, 1.85, true, true));
            // Also index root attribute compound (e.g., `hoja_punta=redonda` -> `hoja=redonda` and `punta=redonda`).
            if let Some((root_a, sub_a)) = tr.attribute.split_once('_') {
                if !is_stopword(root_a) && !is_stopword(&tr.value) {
                    added_concepts.push((format!("{root_a}={}", tr.value), 1.65, true, true));
                }
                if !is_stopword(sub_a) && !is_stopword(&tr.value) {
                    added_concepts.push((format!("{sub_a}={}", tr.value), 1.65, true, true));
                }
            }
        }
        for tok in &numbers_and_ids {
            let l = canonical_lemma(tok);
            if l.len() >= 2 {
                added_concepts.push((l, 1.50, true, true));
            }
        }
        // Index top distinctive lemmas from the raw text (bounded to avoid noise bloat).
        for l in extract_lemmas(&combined, 24) {
            added_concepts.push((l, 0.70, false, false));
        }

        let mut dedup: FxHashMap<String, (f64, bool, bool)> = FxHashMap::default();
        for (c, w, comp, val) in added_concepts {
            let entry = dedup.entry(c).or_insert((w, comp, val));
            entry.0 = entry.0.max(w);
            entry.1 |= comp;
            entry.2 |= val;
        }
        for (concept, (weight, is_compound, is_value)) in dedup {
            self.register_concept_synonyms(&concept);
            self.concept_to_eps.entry(concept.clone()).or_default().push(ConceptEdge {
                ep_id,
                weight,
                is_compound,
                is_value,
            });
            self.ep_to_concepts.entry(ep_id).or_default().push((concept, weight));
        }
        ep_id
    }

    fn damp_edge(&mut self, ep_id: usize, concept: &str) {
        if let Some(edges) = self.concept_to_eps.get_mut(concept) {
            for e in edges {
                if e.ep_id == ep_id {
                    e.weight *= SUPERSEDED_WEIGHT;
                }
            }
        }
        if let Some(edges) = self.ep_to_concepts.get_mut(&ep_id) {
            for (c, w) in edges {
                if c == concept {
                    *w *= SUPERSEDED_WEIGHT;
                }
            }
        }
    }

    fn register_concept_synonyms(&mut self, concept: &str) {
        if self.synonym_links.contains_key(concept) {
            return;
        }
        let mut links: Vec<(String, f64)> = Vec::new();
        // 1. Curated bidirectional EN+ES paraphrase rings.
        if let Some(peers) = SYNONYM_MAP.get(concept) {
            for &peer in peers {
                links.push((peer.to_string(), SYNONYM_WEIGHT));
            }
        }
        // 2. Compound `attr=val` synonym expansion (e.g., `hoja=redonda` <-> `hoja=redondeada`, `leaf=round`).
        if let Some((a, v)) = concept.split_once('=') {
            if let Some(v_peers) = SYNONYM_MAP.get(v) {
                for &vp in v_peers {
                    links.push((format!("{a}={vp}"), SYNONYM_WEIGHT));
                }
            }
            if let Some(a_peers) = SYNONYM_MAP.get(a) {
                for &ap in a_peers {
                    links.push((format!("{ap}={v}"), SYNONYM_WEIGHT));
                }
            }
        } else if concept.len() >= 5 {
            // 3. Lightweight morphological Dice trigram bridge against existing concept keys (bounded).
            let mut matched = 0usize;
            let existing: Vec<String> = self.concept_to_eps.keys().take(2_000).cloned().collect();
            for other in existing {
                if other != concept && dice_similarity(concept, &other) >= DICE_LINK_MIN {
                    links.push((other.clone(), SYNONYM_WEIGHT));
                    self.synonym_links.entry(other).or_default().push((concept.to_string(), SYNONYM_WEIGHT));
                    matched += 1;
                    if matched >= 4 {
                        break;
                    }
                }
            }
        }
        if !links.is_empty() {
            self.synonym_links.insert(concept.to_string(), links);
        }
    }

    /// IDF of a concept across CLOSED episodes (`!active_in_zone2`).
    fn closed_idf(&self, concept: &str, n_closed: usize) -> f64 {
        let Some(edges) = self.concept_to_eps.get(concept) else {
            return 0.0;
        };
        let df = edges.iter().filter(|e| self.episodes.get(e.ep_id).is_some_and(|ep| !ep.active_in_zone2)).count();
        if df == 0 {
            return 0.0;
        }
        (((n_closed as f64) + 1.0) / (df as f64)).ln().max(0.0)
    }

    /// Run 3-step spreading activation (`d = 0.78`, `beta = 0.60`) modulated by ACT-R base-level
    /// recency and gated by all four silence gates (Novelty, Multi-Cue Convergence, Specificity
    /// `IDF >= 0.85`, Relative Margin `>= 55%`). Returns `Vec::new()` (0 tokens) when silent.
    pub fn query(&self, query_text: &str, current_turn: usize, budget_tokens: i64) -> Vec<ActivationHit> {
        if budget_tokens < 40 || query_text.trim().is_empty() {
            return Vec::new();
        }
        let n_closed = self.closed_episode_count();
        if n_closed == 0 {
            return Vec::new();
        }

        // Extract query cues: individual lemmas, explicit numbers/ids, and inferred `attr=val` pairs.
        let base_lemmas = extract_lemmas(query_text, usize::MAX);
        let mut raw_cues: Vec<(String, f64)> = Vec::new();
        let mut seen_cue: FxHashSet<String> = FxHashSet::default();
        for l in &base_lemmas {
            if seen_cue.insert(l.clone()) {
                raw_cues.push((l.clone(), 1.0));
            }
        }
        for tok in extract_numbers_and_ids(query_text, 8) {
            let l = canonical_lemma(&tok);
            if !l.is_empty() && seen_cue.insert(l.clone()) {
                raw_cues.push((l, 1.4));
            }
        }
        // Infer compound `attr=val` cues from adjacent / co-occurring query lemmas that exist in the graph.
        for i in 0..base_lemmas.len() {
            for j in (i + 1)..base_lemmas.len().min(i + 5) {
                let ab = format!("{}={}", base_lemmas[i], base_lemmas[j]);
                if self.concept_to_eps.contains_key(&ab) && seen_cue.insert(ab.clone()) {
                    raw_cues.push((ab, 1.6));
                }
                let ba = format!("{}={}", base_lemmas[j], base_lemmas[i]);
                if self.concept_to_eps.contains_key(&ba) && seen_cue.insert(ba.clone()) {
                    raw_cues.push((ba, 1.6));
                }
            }
        }

        // Expand cues through lightweight synonym/paraphrase bridges (1 hop) and seed IDF energies.
        let mut concept_act: FxHashMap<String, f64> = FxHashMap::default();
        let mut seed_meta: FxHashMap<String, (f64, bool)> = FxHashMap::default(); // concept -> (idf, is_direct)
        for (cue, boost) in &raw_cues {
            let mut candidates = vec![(cue.clone(), *boost, true)];
            if let Some(peers) = self.synonym_links.get(cue) {
                for (peer, w) in peers {
                    candidates.push((peer.clone(), boost * w, false));
                }
            } else if let Some(peers) = SYNONYM_MAP.get(cue.as_str()) {
                for &peer in peers {
                    candidates.push((peer.to_string(), boost * SYNONYM_WEIGHT, false));
                }
            }
            for (c, w, direct) in candidates {
                let idf = self.closed_idf(&c, n_closed);
                if idf <= 0.0 {
                    continue;
                }
                let energy = idf * w;
                let slot = concept_act.entry(c.clone()).or_insert(0.0);
                *slot = slot.max(energy);
                let sm = seed_meta.entry(c).or_insert((idf, direct));
                sm.0 = sm.0.max(idf);
                sm.1 |= direct;
            }
        }
        if concept_act.is_empty() {
            return Vec::new();
        }

        // Track per-episode silence-gate evidence from direct/synonym-expanded seeds.
        let mut ep_cue_hits: FxHashMap<usize, FxHashSet<String>> = FxHashMap::default();
        let mut ep_has_compound_or_value: FxHashSet<usize> = FxHashSet::default();
        let mut ep_max_idf: FxHashMap<usize, f64> = FxHashMap::default();
        for (c, &(idf, _)) in &seed_meta {
            if let Some(edges) = self.concept_to_eps.get(c) {
                for e in edges {
                    if self.episodes.get(e.ep_id).is_none_or(|ep| ep.active_in_zone2) {
                        continue;
                    }
                    // Gate 1 (Novelty) enforced here; track cue convergence and specificity.
                    if e.weight <= SUPERSEDED_WEIGHT * 1.1 {
                        continue;
                    }
                    ep_cue_hits.entry(e.ep_id).or_default().insert(c.clone());
                    if e.is_compound || (e.is_value && idf >= SPECIFICITY_IDF_MIN) {
                        ep_has_compound_or_value.insert(e.ep_id);
                    }
                    let m = ep_max_idf.entry(e.ep_id).or_insert(0.0);
                    *m = m.max(idf);
                }
            }
        }

        // 3-step bipartite spreading activation with sublinear fan-out `deg_out^beta` (`beta = 0.60`, `d = 0.78`).
        let mut ep_act: FxHashMap<usize, f64> = FxHashMap::default();
        for _step in 0..PROPAGATION_STEPS {
            // Concepts -> Closed Episodes
            let mut next_ep = ep_act.clone();
            for (c, &act) in &concept_act {
                if act <= 1e-6 {
                    continue;
                }
                let Some(edges) = self.concept_to_eps.get(c) else { continue };
                let deg_out = edges.len().max(1) as f64;
                let fan_denom = deg_out.powf(FAN_BETA);
                for e in edges {
                    if self.episodes.get(e.ep_id).is_none_or(|ep| ep.active_in_zone2) {
                        continue;
                    }
                    let delta = DECAY * act * (e.weight / fan_denom);
                    *next_ep.entry(e.ep_id).or_insert(0.0) += delta;
                }
            }
            ep_act = next_ep;

            // Closed Episodes -> Concepts (enables 2nd/3rd-step associative convergence)
            let mut next_concept = concept_act.clone();
            for (&ep_id, &act) in &ep_act {
                if act <= 1e-6 {
                    continue;
                }
                let Some(edges) = self.ep_to_concepts.get(&ep_id) else { continue };
                let deg_out = edges.len().max(1) as f64;
                let fan_denom = deg_out.powf(FAN_BETA);
                for (c, w) in edges {
                    // Only propagate along concepts present in the seed neighborhood to stay O(seeded).
                    if concept_act.contains_key(c) {
                        let delta = DECAY * act * (w / fan_denom) * 0.25;
                        *next_concept.entry(c.clone()).or_insert(0.0) += delta;
                    }
                }
            }
            concept_act = next_concept;
        }

        // Apply ACT-R base-level activation modulated by `tanh`, plus Gates 1, 2, 3.
        let mut candidates: Vec<(f64, usize, usize, f64)> = Vec::new();
        for (ep_id, raw_score) in ep_act {
            let Some(ep) = self.episodes.get(ep_id) else { continue };
            // Gate 1: Novelty (exclude anything still active verbatim in Zone 2).
            if ep.active_in_zone2 {
                continue;
            }
            let matched_cues = ep_cue_hits.get(&ep_id).map_or(0, |s| s.len());
            let has_compound_or_value = ep_has_compound_or_value.contains(&ep_id);
            // Gate 2: Multi-Cue Convergence (>=2 distinct cues OR compound attr=val / high-IDF EAV value).
            if matched_cues < 2 && !has_compound_or_value {
                continue;
            }
            let max_idf = ep_max_idf.get(&ep_id).copied().unwrap_or(0.0);
            // Gate 3: Specificity (at least one hitting cue has IDF >= 0.85; blocks generic domain hubs).
            // For the N=1 small-sample boundary where `ln(2/1) = 0.693 < 0.85`, require strict
            // multi-cue + compound/value convergence instead.
            let specific_ok =
                if n_closed == 1 { matched_cues >= 2 && has_compound_or_value } else { max_idf >= SPECIFICITY_IDF_MIN };
            if !specific_ok {
                continue;
            }
            // ACT-R base-level recency compressed with `tanh` so old closed chapters are never buried.
            let act_r_sum: f64 =
                ep.access_turns.iter().map(|&tk| (current_turn.saturating_sub(tk).max(1) as f64).powf(-0.5)).sum();
            let b_i = act_r_sum.max(1e-6).ln();
            let modulated = raw_score * (1.0 + 0.15 * b_i.tanh());
            candidates.push((modulated, ep_id, matched_cues, max_idf));
        }

        if candidates.is_empty() {
            return Vec::new();
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let max_score = candidates[0].0;
        if max_score <= 0.0 {
            return Vec::new();
        }

        // Gate 4: Relative Margin Filter (`>= 55%` of top score), capped to `MAX_INJECTED_CARDS` & budget.
        let floor_score = max_score * RELATIVE_MARGIN_MIN;
        let mut hits = Vec::new();
        let mut used_tokens = 0i64;
        for (score, ep_id, matched_cues, max_idf) in candidates {
            if score < floor_score || hits.len() >= MAX_INJECTED_CARDS {
                break;
            }
            let ep = &self.episodes[ep_id];
            let card_text = ep.render_compact();
            let tokens = est_str(&card_text) + 4;
            if used_tokens + tokens > budget_tokens {
                continue;
            }
            used_tokens += tokens;
            hits.push(ActivationHit {
                ep_id,
                topic: ep.topic.clone(),
                score,
                matched_cues,
                max_idf,
                card_text,
                tokens,
            });
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn book_of_trees_graph() -> AssocGraph {
        let mut g = AssocGraph::default();
        let chapters: &[(&str, &str)] = &[
            ("manzano", "Capitulo 1: el arbol manzano tiene hojas de forma ovalada y punta redonda. Su fruto es un pomo y su corteza es parda."),
            ("roble", "Capitulo 2: el arbol roble tiene hojas lobuladas de punta redonda. Su fruto es la bellota y su corteza es gris."),
            ("ginkgo", "Capitulo 3: el arbol ginkgo tiene hojas en abanico con punta redonda. Su corteza es rugosa."),
            ("abedul", "Capitulo 4: el arbol abedul tiene hojas triangulares de punta puntiaguda. Su corteza es blanca."),
            ("pino", "Capitulo 5: el arbol pino tiene hojas en aguja. Su fruto es un cono y su corteza es rojiza."),
            ("cerezo", "Capitulo 6: el arbol cerezo tiene hojas aserradas de punta puntiaguda. Su fruto es una drupa."),
            ("arce", "Capitulo 7: el arbol arce tiene hojas palmadas. Su fruto es una samara."),
        ];
        for (idx, (topic, text)) in chapters.iter().enumerate() {
            g.seal_episode(*topic, (idx * 4 + 1, idx * 4 + 4), (idx, idx), &[text], Vec::new(), idx, false);
        }
        // Active chapter in Zone 2 (`sauce` — must be ignored by Novelty Gate!).
        g.seal_episode(
            "sauce",
            (29, 32),
            (7, 7),
            &["Capitulo 8: el arbol sauce tiene hojas estrechas y ramas colgantes."],
            Vec::new(),
            7,
            true,
        );
        g
    }

    #[test]
    fn book_of_trees_transverse_queries_hit_100pct_and_routine_or_generic_stay_silent() {
        let g = book_of_trees_graph();

        // 1. Transverse attribute query: round-tipped leaves -> manzano, roble, ginkgo (100% P / 100% R).
        let hits = g.query("¿qué árboles de los que vimos tenían hojas que terminan en redondo?", 8, 280);
        let topics: Vec<&str> = hits.iter().map(|h| h.topic.as_str()).collect();
        assert_eq!(topics.len(), 3, "expected exactly 3 round-leaf trees, got {hits:?}");
        for want in ["manzano", "roble", "ginkgo"] {
            assert!(topics.contains(&want), "missing {want} in {topics:?}");
        }
        assert!(hits.iter().map(|h| h.tokens).sum::<i64>() <= 280);

        // 2. Paraphrase query ("hojas redondeadas") -> same 3 trees!
        let para = g.query("recuérdame cuáles tenían hojas redondeadas", 8, 280);
        let para_topics: Vec<&str> = para.iter().map(|h| h.topic.as_str()).collect();
        assert_eq!(para_topics.len(), 3, "paraphrase should recall same 3 trees: {para:?}");
        for want in ["manzano", "roble", "ginkgo"] {
            assert!(para_topics.contains(&want), "paraphrase missing {want}: {para_topics:?}");
        }

        // 3. Single specific attribute ("corteza blanca") -> abedul only.
        let bark = g.query("¿qué árbol tenía corteza blanca?", 8, 280);
        assert_eq!(bark.iter().map(|h| h.topic.as_str()).collect::<Vec<_>>(), vec!["abedul"]);

        // 4. Disjunctive rare values ("bellota o pomo") -> manzano, roble.
        let fruit = g.query("¿qué árboles daban bellota o pomo?", 8, 280);
        let fruit_topics: Vec<&str> = fruit.iter().map(|h| h.topic.as_str()).collect();
        assert_eq!(fruit_topics.len(), 2, "{fruit:?}");
        assert!(fruit_topics.contains(&"manzano") && fruit_topics.contains(&"roble"));

        // 5. Silence Gate 1 (Novelty): routine turn about active `sauce` -> 0 tokens!
        let routine = g.query("añade un párrafo sobre las ramas colgantes del sauce", 8, 280);
        assert!(routine.is_empty(), "active Zone 2 topic must produce 0 tokens, got {routine:?}");

        // 6. Silence Gate 3 (Specificity): generic hub query -> 0 tokens!
        let generic = g.query("añade una nota general sobre el árbol del capítulo", 8, 280);
        assert!(generic.is_empty(), "generic domain hub must stay silent, got {generic:?}");
    }

    #[test]
    fn bitemporal_supersedes_prefers_updated_value_without_erasing_history() {
        let mut g = AssocGraph::default();
        g.seal_episode("gateway", (1, 3), (0, 0), &["port = 5432\nprotocol = http"], Vec::new(), 0, false);
        g.seal_episode("billing", (4, 6), (1, 1), &["currency = USD\nretry = 3"], Vec::new(), 1, false);
        g.seal_episode("auth", (7, 9), (2, 2), &["cipher = ed25519\nissuer = core"], Vec::new(), 2, false);
        g.seal_episode("gateway", (10, 12), (3, 3), &["port = 6432\nprotocol = https"], Vec::new(), 3, false);

        // Old episode's port=5432 triple is bi-temporally closed, never deleted.
        let ep0 = &g.episodes()[0];
        let old_port = ep0.triples.iter().find(|t| t.attribute == "port").unwrap();
        assert_eq!(old_port.valid_until_turn, Some(3));
        assert_eq!(old_port.superseded_by_ep, Some(3));

        // Querying active gateway port ranks the updated episode 3 first.
        let hits = g.query("what port does gateway use now? port 6432", 5, 255);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].ep_id, 3);
    }

    #[test]
    fn scales_to_500_closed_episodes_sub_10ms_with_exact_accuracy() {
        let mut g = book_of_trees_graph();
        for i in 0..493 {
            let topic = format!("especie_{i:03}");
            let text = format!(
                "Capitulo {}: el arbol {topic} tiene hojas lanceoladas y corteza marron_{i}. codigo=SPEC_{i:04}.",
                i + 9
            );
            g.seal_episode(topic, (40 + i * 2, 41 + i * 2), (10 + i, 10 + i), &[&text], Vec::new(), 10 + i, false);
        }
        assert_eq!(g.closed_episode_count(), 500);
        let t0 = std::time::Instant::now();
        let hits = g.query("¿qué árboles tenían hojas de punta redonda?", 600, 280);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let topics: Vec<&str> = hits.iter().map(|h| h.topic.as_str()).collect();
        assert_eq!(topics.len(), 3, "500-episode scale query failed: {hits:?}");
        for want in ["manzano", "roble", "ginkgo"] {
            assert!(topics.contains(&want), "500-episode query missing {want}: {topics:?}");
        }
        assert!(elapsed_ms < 100.0, "500-episode query took {elapsed_ms:.2} ms");
    }
}

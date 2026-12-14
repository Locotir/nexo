//! Knowledge cards: Scribe consolidation, human cards, approval and deprecation.

use super::*;

impl ProjectStore {
    /// Run Scribe knowledge consolidation outside of `node_report` (e.g. coordinator `project_knowledge` tool).
    pub fn consolidate_proposals(
        &self,
        raw_slug: &str,
        source_node: Option<&str>,
        author: &str,
        proposals: &[KnowledgeProposal],
    ) -> Result<ScribeOutcome, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let outcome = consolidate_in_project(&mut p, source_node, author, proposals, now)?;
            if !outcome.added_active.is_empty() || !outcome.added_proposed.is_empty() {
                p.updated_at = now;
                p.rev = p.rev.saturating_add(1);
                self.save_unlocked(&p)?;
                self.bump_seq_and_log(&slug, "knowledge_consolidated", source_node.map(str::to_string), None)?;
            }
            Ok(outcome)
        })
    }

    /// Human-authored knowledge entry (immediately `Active`; atomically supersedes target if named).
    pub fn add_human_knowledge(
        &self,
        raw_slug: &str,
        kind: KnowledgeKind,
        title: &str,
        body: &str,
        tags: Vec<String>,
        supersedes: Option<String>,
    ) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        let title = clamp_line(title, KNOWLEDGE_TITLE_MAX_CHARS);
        let body = clamp_text(body, KNOWLEDGE_BODY_MAX_CHARS);
        if title.is_empty() || body.is_empty() {
            return Err("knowledge entry requires non-empty title and body".into());
        }
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            if let Some(ref target) = supersedes {
                ensure_not_replaced(&p, target)?;
                if let Some(old) = p.knowledge.iter_mut().find(|k| &k.id == target) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                }
            }
            let id = next_id("k", p.knowledge.iter().map(|k| k.id.as_str()));
            let dedupe_key = knowledge_dedupe_key(kind, &title, &body);
            let entry = KnowledgeEntry {
                id: id.clone(),
                kind,
                title,
                body,
                tags: clean_tags(tags),
                status: KnowledgeStatus::Active,
                supersedes,
                source_node: None,
                author: "human".into(),
                dedupe_key,
                created_at: now,
                updated_at: now,
            };
            p.knowledge.push(entry.clone());
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_added", Some(id), Some(kind.as_str().into()))?;
            Ok(entry)
        })
    }

    /// Approve a `Proposed` knowledge entry (`Proposed -> Active`) and atomically mark any `supersedes` target `Superseded`.
    pub fn approve_knowledge(&self, raw_slug: &str, entry_id: &str) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let entry = p
                .knowledge_entry(entry_id)
                .ok_or_else(|| format!("knowledge entry {entry_id:?} not found in {slug:?}"))?;
            match entry.status {
                KnowledgeStatus::Active => return Ok(entry.clone()),
                KnowledgeStatus::Superseded => return Err(format!("knowledge entry {entry_id:?} is superseded")),
                KnowledgeStatus::Proposed => {}
            }
            if let Some(old_id) = entry.supersedes.clone() {
                ensure_not_replaced(&p, &old_id)?;
                if let Some(old) = p.knowledge.iter_mut().find(|k| k.id == old_id) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                }
            }
            let entry = p.knowledge.iter_mut().find(|k| k.id == entry_id).expect("checked");
            entry.status = KnowledgeStatus::Active;
            entry.updated_at = now;
            let out = entry.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_approved", Some(entry_id.to_string()), None)?;
            Ok(out)
        })
    }

    /// Mark a knowledge entry `Superseded` (rejects a proposal or deprecates an active card).
    pub fn deprecate_knowledge(&self, raw_slug: &str, entry_id: &str) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let entry = p
                .knowledge
                .iter_mut()
                .find(|k| k.id == entry_id)
                .ok_or_else(|| format!("knowledge entry {entry_id:?} not found in {slug:?}"))?;
            entry.status = KnowledgeStatus::Superseded;
            entry.updated_at = now;
            let out = entry.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_superseded", Some(entry_id.to_string()), None)?;
            Ok(out)
        })
    }
}

/// A card has at most one active replacement.
fn ensure_not_replaced(p: &Project, target: &str) -> Result<(), String> {
    match p.knowledge.iter().find(|k| k.status == KnowledgeStatus::Active && k.supersedes.as_deref() == Some(target)) {
        Some(k) => Err(format!("knowledge entry {target:?} is already superseded by active entry {:?}", k.id)),
        None => Ok(()),
    }
}

/// Layer C Scribe consolidation inside an already-locked `Project`.
///
/// - Deduplicates against existing `Active`/`Proposed` cards via SHA-256 `dedupe_key`.
/// - Detects same-kind/same-title active cards to populate `supersedes` automatically when omitted.
/// - Enforces trust tiers: agent-authored `Rule` and `Decision` cards (and any `Ref` that
///   supersedes an existing card) land as `Proposed` for 1-key human approval in Inbox; low-risk
///   new `Ref` cards land directly as `Active`.
pub(super) fn consolidate_in_project(
    p: &mut Project,
    source_node: Option<&str>,
    author: &str,
    proposals: &[KnowledgeProposal],
    now: u64,
) -> Result<ScribeOutcome, String> {
    let mut outcome = ScribeOutcome::default();
    let is_human = author == "human";
    for prop in proposals {
        let title = clamp_line(&prop.title, KNOWLEDGE_TITLE_MAX_CHARS);
        let body = clamp_text(&prop.body, KNOWLEDGE_BODY_MAX_CHARS);
        if title.is_empty() || body.is_empty() {
            continue;
        }
        let dedupe_key = knowledge_dedupe_key(prop.kind, &title, &body);
        if p.knowledge.iter().any(|k| k.status != KnowledgeStatus::Superseded && k.dedupe_key == dedupe_key) {
            outcome.skipped_duplicates += 1;
            continue;
        }
        // Auto-detect an active card of the same kind + normalized title to mark as superseded.
        let norm_title = title.to_ascii_lowercase();
        let supersedes = prop.supersedes.clone().or_else(|| {
            p.knowledge
                .iter()
                .rev()
                .find(|k| {
                    k.status == KnowledgeStatus::Active
                        && k.kind == prop.kind
                        && k.title.to_ascii_lowercase() == norm_title
                })
                .map(|k| k.id.clone())
        });
        let auto_active = is_human || (prop.kind == KnowledgeKind::Ref && supersedes.is_none());
        let status = if auto_active { KnowledgeStatus::Active } else { KnowledgeStatus::Proposed };
        if auto_active {
            if let Some(ref old_id) = supersedes {
                ensure_not_replaced(p, old_id)?;
                if let Some(old) = p.knowledge.iter_mut().find(|k| &k.id == old_id) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                    outcome.superseded.push(old_id.clone());
                }
            }
        }
        let id = next_id("k", p.knowledge.iter().map(|k| k.id.as_str()));
        p.knowledge.push(KnowledgeEntry {
            id: id.clone(),
            kind: prop.kind,
            title,
            body,
            tags: clean_tags(prop.tags.clone()),
            status,
            supersedes,
            source_node: source_node.map(str::to_string),
            author: author.to_string(),
            dedupe_key,
            created_at: now,
            updated_at: now,
        });
        if auto_active {
            outcome.added_active.push(id);
        } else {
            outcome.added_proposed.push(id);
        }
    }
    Ok(outcome)
}

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for t in tags {
        let s = clamp_line(&t, 48).to_ascii_lowercase();
        if !s.is_empty() && !out.contains(&s) && out.len() < 16 {
            out.push(s);
        }
    }
    out
}

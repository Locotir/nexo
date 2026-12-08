//! Cached, append-only index of a conversation built directly from [`Message`] values.
//!
//! Avoids serializing the history to `serde_json::Value` and builds the lexicon, turn/thread model,
//! and inverted term posting lists once across sibling sub-agents, budget retries, and subsequent
//! append-only turns while matching [`super::select_but`] exactly.

use nexo_core::message::{Message, Part, Role};

use super::*;

struct IdxUnit {
    msg: usize,
    block: usize,
    part_idx: usize,
    kind: Kind,
    tool: String,
    #[cfg(test)]
    is_request: bool,
    is_stub: bool,
    info: Option<Info>,
    /// Precomputed command prefix from `history[msg - 1]` for `Kind::Result` units without a file path.
    result_cmd: Option<String>,
}

struct IdxCand {
    unit: usize,
    lines: Option<(usize, usize)>,
    bytes: Option<(usize, usize)>,
    words: Set,
    error: bool,
    stale: bool,
}

/// Reusable, incrementally extendable curated-selection index over `history[0..indexed_len]`.
#[derive(Default)]
pub(crate) struct CuratedIndex {
    indexed_len: usize,
    lex: Lex,
    units: Vec<IdxUnit>,
    #[cfg(test)]
    by_msg: Vec<(usize, usize)>,
    tool_names: FxHashMap<String, String>,
    calls: FxHashMap<String, Info>,
    write_calls: Vec<(String, String, usize)>,
    failed_calls: FxHashSet<String>,
    max_write: FxHashMap<String, usize>,
    threads: Threads,
    cands: Vec<IdxCand>,
    /// Candidate indices for each `Kind::User` message (used to exclude `skip` in O(1)).
    user_cands_by_msg: FxHashMap<usize, Vec<u32>>,
    /// Candidate indices for each single-file `Read` path (used to mark stale on later writes).
    read_cands_by_path: FxHashMap<String, Vec<u32>>,
    /// Inverted index: `word_id -> sorted Vec<cand_idx>` for candidate chunks containing `word_id` in `terms`.
    postings_terms: Vec<Vec<u32>>,
    active_cands: usize,
    stale_count: usize,
}

/// Candidate pool scored once for `(task, skip)`, ready for fast greedy picks across budget retries.
pub(crate) struct PreparedSelection {
    scored: Vec<Scored>,
    idf_of: FxHashMap<u32, f64>,
    #[cfg(test)]
    n: usize,
    #[cfg(test)]
    rel: Vec<f64>,
}

impl CuratedIndex {
    pub(crate) fn build(history: &[Message]) -> CuratedIndex {
        let mut idx = CuratedIndex::default();
        idx.index_range(history, 0);
        idx
    }

    pub(crate) fn indexed_len(&self) -> usize {
        self.indexed_len
    }

    /// Extends the index with appended messages `self.indexed_len..history.len()`.
    /// Returns `false` if a newly arrived failed tool result invalidates an earlier write call
    /// (caller should rebuild from scratch).
    pub(crate) fn extend(&mut self, history: &[Message]) -> bool {
        let from = self.indexed_len;
        if from == history.len() {
            return true;
        }
        if from > history.len() {
            return false;
        }
        // If a newly arrived error result fails a write call from before `from`, earlier reads of that
        // path were omitted from postings as stale and must be re-indexed from scratch.
        for m in &history[from..] {
            if m.role != Role::User {
                continue;
            }
            for p in &m.content {
                if let Part::ToolResult { call_id, is_error: true, .. } = p {
                    if self.write_calls.iter().any(|(id, _, mi)| *mi < from && id == call_id) {
                        return false;
                    }
                }
            }
        }
        self.index_range(history, from);
        true
    }

    fn index_range(&mut self, history: &[Message], from: usize) {
        // 1. Pre-scan the new range for write calls and failed tool results so `max_write` is exact
        //    before indexing candidates in this range.
        let prev_writes = self.write_calls.len();
        for (mi, m) in history.iter().enumerate().skip(from) {
            match m.role {
                Role::Assistant => {
                    for p in &m.content {
                        if let Part::ToolCall { id, name, args } = p {
                            let info = classify(name, Some(args));
                            if let (Some(path), ToolKind::Write) = (info.path, info.kind) {
                                self.write_calls.push((id.clone(), path, mi));
                            }
                        }
                    }
                }
                Role::User => {
                    for p in &m.content {
                        if let Part::ToolResult { call_id, is_error: true, .. } = p {
                            self.failed_calls.insert(call_id.clone());
                        }
                    }
                }
            }
        }
        for (id, path, mi) in &self.write_calls[prev_writes..] {
            let mi = *mi;
            if self.failed_calls.contains(id) {
                continue;
            }
            let grew = self.max_write.get(path).is_none_or(|&old| mi > old);
            if grew {
                self.max_write.insert(path.clone(), mi);
                if from > 0 {
                    if let Some(rcands) = self.read_cands_by_path.get(path) {
                        for &ci in rcands {
                            let cand = &mut self.cands[ci as usize];
                            if !cand.stale && self.units[cand.unit].msg < mi {
                                cand.stale = true;
                                self.stale_count += 1;
                                self.active_cands -= 1;
                            }
                        }
                    }
                }
            }
        }

        // 2. Index each new message into units, threads, and candidate postings.
        let mut msg_units: Vec<(Set, Set, usize, bool, bool)> = Vec::new();
        for (mi, m) in history.iter().enumerate().skip(from) {
            #[cfg(test)]
            let lo = self.units.len();
            let user = m.role == Role::User;
            msg_units.clear();
            let mut bi = 0usize;
            for (part_idx, part) in m.content.iter().enumerate() {
                if matches!(part, Part::Image { .. }) {
                    continue;
                }
                let this_bi = bi;
                bi += 1;
                match (user, part) {
                    (true, Part::Text { text }) => {
                        let tokens = est_part(part);
                        let (terms, words) = self.lex.analyze(text);
                        let is_req = is_request(text);
                        let u_idx = self.units.len();
                        self.units.push(IdxUnit {
                            msg: mi,
                            block: this_bi,
                            part_idx,
                            kind: Kind::User,
                            tool: String::new(),
                            #[cfg(test)]
                            is_request: is_req,
                            is_stub: false,
                            info: None,
                            result_cmd: None,
                        });
                        let ci = self.push_cand(
                            IdxCand {
                                unit: u_idx,
                                lines: None,
                                bytes: None,
                                words: words.clone(),
                                error: false,
                                stale: false,
                            },
                            &terms,
                        );
                        self.user_cands_by_msg.entry(mi).or_default().push(ci);
                        msg_units.push((terms, words, tokens, is_req, false));
                    }
                    (true, Part::ToolResult { call_id, name, content, is_error: part_is_error }) => {
                        let stub = {
                            let rt = crate::brief::units::result_text_cow(content);
                            crate::reads::is_unchanged_note(&rt) || crate::dedup::is_dedup_note(&rt)
                        };
                        let eff_content: &[Part] = if stub { &[] } else { content.as_slice() };
                        let tool = self.tool_names.get(call_id).cloned().unwrap_or_else(|| "?".into());
                        let info = self.calls.get(call_id).cloned();
                        let tokens = est_tool_result(call_id, name.as_deref(), eff_content, *part_is_error);
                        let result_cmd = if info.as_ref().and_then(|x| x.path.as_deref()).is_none() && mi > 0 {
                            let mut cmd = String::new();
                            for prev_p in &history[mi - 1].content {
                                if let Part::ToolCall { id, name: cn, args } = prev_p {
                                    if id == call_id {
                                        let input = (!is_falsy(args)).then_some(args);
                                        cmd = classify(cn, input).command.unwrap_or_default();
                                    }
                                }
                            }
                            (!cmd.is_empty()).then(|| py::prefix(&cmd, 80).to_string())
                        } else {
                            None
                        };
                        let read_path =
                            info.as_ref().and_then(|x| if x.kind == ToolKind::Read { x.path.clone() } else { None });
                        let is_stale =
                            read_path.as_deref().is_some_and(|p| self.max_write.get(p).is_some_and(|&wm| wm > mi));
                        let u_idx = self.units.len();
                        self.units.push(IdxUnit {
                            msg: mi,
                            block: this_bi,
                            part_idx,
                            kind: Kind::Result,
                            tool,
                            #[cfg(test)]
                            is_request: false,
                            is_stub: stub,
                            info,
                            result_cmd,
                        });
                        let text = text_of_parts(eff_content);
                        let mut unit_terms = Vec::new();
                        let mut unit_words = Vec::new();
                        for (a, b, ba, bb) in split_paragraph_bytes(&text) {
                            let part_str = &text[ba..bb];
                            let (c_terms, c_words) = self.lex.analyze(part_str);
                            unit_terms.extend_from_slice(&c_terms);
                            unit_words.extend_from_slice(&c_words);
                            if !is_stale {
                                let err = is_error(part_str);
                                let ci = self.push_cand(
                                    IdxCand {
                                        unit: u_idx,
                                        lines: Some((a, b)),
                                        bytes: Some((ba, bb)),
                                        words: c_words,
                                        error: err,
                                        stale: false,
                                    },
                                    &c_terms,
                                );
                                if let Some(ref p) = read_path {
                                    self.read_cands_by_path.entry(p.clone()).or_default().push(ci);
                                }
                            }
                        }
                        unit_terms.sort_unstable();
                        unit_terms.dedup();
                        unit_words.sort_unstable();
                        unit_words.dedup();
                        msg_units.push((unit_terms, unit_words, tokens, false, true));
                    }
                    (false, Part::Text { text }) => {
                        let tokens = est_part(part);
                        let (terms, words) = self.lex.analyze(text);
                        let u_idx = self.units.len();
                        self.units.push(IdxUnit {
                            msg: mi,
                            block: this_bi,
                            part_idx,
                            kind: Kind::Text,
                            tool: String::new(),
                            #[cfg(test)]
                            is_request: false,
                            is_stub: false,
                            info: None,
                            result_cmd: None,
                        });
                        self.push_cand(
                            IdxCand {
                                unit: u_idx,
                                lines: None,
                                bytes: None,
                                words: words.clone(),
                                error: false,
                                stale: false,
                            },
                            &terms,
                        );
                        msg_units.push((terms, words, tokens, false, false));
                    }
                    (false, Part::Reasoning { text, .. }) => {
                        let (terms, words) = self.lex.analyze(text);
                        self.units.push(IdxUnit {
                            msg: mi,
                            block: this_bi,
                            part_idx,
                            kind: Kind::Thinking,
                            tool: String::new(),
                            #[cfg(test)]
                            is_request: false,
                            is_stub: false,
                            info: None,
                            result_cmd: None,
                        });
                        msg_units.push((terms, words, 4, false, false));
                    }
                    (false, Part::ToolCall { id, name, args }) => {
                        self.tool_names.insert(id.clone(), name.clone());
                        let info = classify(name, Some(args));
                        self.calls.insert(id.clone(), info.clone());
                        let text = flat(Some(args));
                        let tokens = est_part(part);
                        let (terms, words) = self.lex.analyze(&text);
                        let u_idx = self.units.len();
                        self.units.push(IdxUnit {
                            msg: mi,
                            block: this_bi,
                            part_idx,
                            kind: Kind::Call,
                            tool: name.clone(),
                            #[cfg(test)]
                            is_request: false,
                            is_stub: false,
                            info: Some(info),
                            result_cmd: None,
                        });
                        if name != "task" && tokens >= 40 {
                            self.push_cand(
                                IdxCand {
                                    unit: u_idx,
                                    lines: None,
                                    bytes: None,
                                    words: words.clone(),
                                    error: false,
                                    stale: false,
                                },
                                &terms,
                            );
                        }
                        msg_units.push((terms, words, tokens, false, false));
                    }
                    _ => continue,
                }
            }
            #[cfg(test)]
            {
                let hi = self.units.len();
                self.by_msg.push((lo, hi));
            }
            let starts =
                if mi == 0 { true } else { user && !msg_units.iter().any(|u| u.4) && msg_units.iter().any(|u| u.3) };
            if starts {
                let req = union_refs(msg_units.iter().filter(|u| u.3).map(|u| u.0.as_slice()));
                let names = union_refs(msg_units.iter().filter(|u| u.3).map(|u| u.1.as_slice()));
                self.threads.open_with(mi, req, names);
            }
            for (u_terms, u_words, u_tokens, _, _) in msg_units.drain(..) {
                self.threads.ingest_unit(&u_terms, &u_words, u_tokens);
            }
        }
        self.indexed_len = history.len();
    }

    fn push_cand(&mut self, cand: IdxCand, terms: &[u32]) -> u32 {
        let ci = self.cands.len() as u32;
        self.cands.push(cand);
        self.active_cands += 1;
        if self.postings_terms.len() < self.lex.strs.len() {
            self.postings_terms.resize_with(self.lex.strs.len(), Vec::new);
        }
        for &w in terms {
            self.postings_terms[w as usize].push(ci);
        }
        ci
    }

    fn label(&self, unit_idx: usize) -> String {
        let u = &self.units[unit_idx];
        match u.kind {
            Kind::User => return "the person".into(),
            Kind::Text => return "the main agent".into(),
            _ => {}
        }
        let path = u.info.as_ref().and_then(|x| x.path.as_deref());
        if u.kind == Kind::Call {
            return py::strip(&format!("{} {}", u.tool, path.unwrap_or(""))).to_string();
        }
        let what = path.or(u.result_cmd.as_deref()).unwrap_or("");
        py::strip(&format!("{} {what}", u.tool)).to_string()
    }

    fn unit_text<'h>(&self, u: &IdxUnit, history: &'h [Message]) -> Cow<'h, str> {
        if u.is_stub {
            return Cow::Borrowed("");
        }
        match &history[u.msg].content[u.part_idx] {
            Part::Text { text } | Part::Reasoning { text, .. } => Cow::Borrowed(text.as_str()),
            Part::ToolCall { args, .. } => Cow::Owned(flat(Some(args))),
            Part::ToolResult { content, .. } => text_of_parts(content),
            _ => Cow::Borrowed(""),
        }
    }

    /// Scores and trims all matching candidates for `(task, skip)` once so budget retries only re-run
    /// the fast greedy loop in [`PreparedSelection::pick`].
    pub(crate) fn prepare(&self, task: &str, history: &[Message], skip: Option<usize>) -> PreparedSelection {
        let mut qlex = QueryLex::new(&self.lex);
        let (q_terms, q_names) = qlex.analyze(task);
        let skip_cands: &[u32] = skip.and_then(|m| self.user_cands_by_msg.get(&m)).map(Vec::as_slice).unwrap_or(&[]);
        let active = self.active_cands.saturating_sub(skip_cands.len());
        if active == 0 || q_terms.is_empty() {
            return PreparedSelection {
                scored: Vec::new(),
                idf_of: FxHashMap::default(),
                #[cfg(test)]
                n: 0,
                #[cfg(test)]
                rel: Vec::new(),
            };
        }
        let (n, rel) = self.threads.relevance_for_task(&q_terms, &q_names, is_request(task));
        let big_n = active as f64;
        let mut idf: Vec<(u32, f64)> = q_terms
            .iter()
            .map(|&w| {
                let d = match self.postings_terms.get(w as usize) {
                    None => 0,
                    Some(list) if self.stale_count == 0 && skip_cands.is_empty() => list.len(),
                    Some(list) if self.stale_count == 0 => {
                        let skipped = skip_cands.iter().filter(|c| list.binary_search(c).is_ok()).count();
                        list.len() - skipped
                    }
                    Some(list) => {
                        list.iter().filter(|&&c| !self.cands[c as usize].stale && !skip_cands.contains(&c)).count()
                    }
                };
                let x = (1.0 + big_n / (1 + d) as f64).ln();
                (w, if has(&q_names, w) { x * 2.0 } else { x })
            })
            .collect();
        // Sums run over words in lexicographical order, matching `select_but`.
        idf.sort_by(|a, b| qlex.str(a.0).cmp(qlex.str(b.0)));
        let idf_of: FxHashMap<u32, f64> = idf.iter().copied().collect();
        let total = idf.iter().map(|x| x.1).sum::<f64>();
        let total = if total == 0.0 { 1.0 } else { total };

        let mut scored = Vec::new();
        if idf.len() <= 64 {
            // Fast path (nearly all tasks): accumulate term hits in a flat u64 bitmask, avoiding
            // tens of thousands of per-candidate Vec allocations under parallel sibling queries.
            let mut masks = vec![0u64; self.cands.len()];
            let mut touched: Vec<u32> = Vec::new();
            let mut idf_bit: FxHashMap<u32, u8> = FxHashMap::default();
            for (bit, &(w, _)) in idf.iter().enumerate() {
                idf_bit.insert(w, bit as u8);
                let Some(list) = self.postings_terms.get(w as usize) else { continue };
                let bmask = 1u64 << bit;
                for &ci in list {
                    let i = ci as usize;
                    if self.cands[i].stale || skip_cands.contains(&ci) {
                        continue;
                    }
                    if masks[i] == 0 {
                        touched.push(ci);
                    }
                    masks[i] |= bmask;
                }
            }
            touched.sort_unstable();
            for ci in touched {
                let mask = masks[ci as usize];
                let c = &self.cands[ci as usize];
                let mut weight = 0.0;
                let mut m = mask;
                while m != 0 {
                    let bit = m.trailing_zeros() as usize;
                    weight += idf[bit].1;
                    m &= m - 1;
                }
                let named = q_names.iter().any(|&w| has(&c.words, w));
                if weight / total < MIN_SHARE && !named {
                    continue;
                }
                let mut hold = Vec::with_capacity(mask.count_ones() as usize);
                let mut m = mask;
                while m != 0 {
                    let bit = m.trailing_zeros() as usize;
                    hold.push(idf[bit].0);
                    m &= m - 1;
                }
                let u = &self.units[c.unit];
                let unit_text = self.unit_text(u, history);
                let (a, b, mut lines) = slice_cand_lines(&unit_text, c.lines, c.bytes);
                if lines.len() > LONG {
                    lines = trim_bitmask(&lines, &idf, &idf_bit, &qlex);
                }
                let text = lines.join("\n").trim_matches('\n').to_string();
                if py::strip(&text).is_empty() {
                    continue;
                }
                let r = if rel.is_empty() { 1.0 } else { rel[self.threads.turn_of(u.msg, n)] };
                let factor = (0.35 + 0.65 * r) * if c.error { 1.15 } else { 1.0 };
                let tokens = py::len(&text) / 4 + 1;
                scored.push(Scored {
                    unit: c.unit,
                    msg: u.msg,
                    block: u.block,
                    start: a,
                    end: b,
                    hold,
                    factor,
                    text,
                    tokens,
                });
            }
        } else {
            // General path for tasks with > 64 unique query terms.
            let mut touched: Vec<u32> = Vec::new();
            let mut holds: FxHashMap<u32, Set> = FxHashMap::default();
            for &(w, _) in &idf {
                let Some(list) = self.postings_terms.get(w as usize) else { continue };
                for &ci in list {
                    if self.cands[ci as usize].stale || skip_cands.contains(&ci) {
                        continue;
                    }
                    holds
                        .entry(ci)
                        .or_insert_with(|| {
                            touched.push(ci);
                            Vec::new()
                        })
                        .push(w);
                }
            }
            touched.sort_unstable();
            for ci in touched {
                let hold = holds.remove(&ci).unwrap();
                let c = &self.cands[ci as usize];
                let weight: f64 = hold.iter().map(|w| idf_of[w]).sum();
                let named = q_names.iter().any(|&w| has(&c.words, w));
                if weight / total < MIN_SHARE && !named {
                    continue;
                }
                let u = &self.units[c.unit];
                let unit_text = self.unit_text(u, history);
                let (a, b, mut lines) = slice_cand_lines(&unit_text, c.lines, c.bytes);
                if lines.len() > LONG {
                    lines = trim_qlex(&lines, &idf, &mut qlex);
                }
                let text = lines.join("\n").trim_matches('\n').to_string();
                if py::strip(&text).is_empty() {
                    continue;
                }
                let r = if rel.is_empty() { 1.0 } else { rel[self.threads.turn_of(u.msg, n)] };
                let factor = (0.35 + 0.65 * r) * if c.error { 1.15 } else { 1.0 };
                let tokens = py::len(&text) / 4 + 1;
                scored.push(Scored {
                    unit: c.unit,
                    msg: u.msg,
                    block: u.block,
                    start: a,
                    end: b,
                    hold,
                    factor,
                    text,
                    tokens,
                });
            }
        }

        PreparedSelection {
            scored,
            idf_of,
            #[cfg(test)]
            n,
            #[cfg(test)]
            rel,
        }
    }

    #[cfg(test)]
    pub(crate) fn select_but(&self, task: &str, history: &[Message], budget: i64, skip: Option<usize>) -> Reply {
        let prepared = self.prepare(task, history, skip);
        let spans = prepared.pick(self, budget);
        let current = prepared.n.checked_sub(1);
        let mut asks: Vec<(f64, usize)> = (1..prepared.n)
            .filter(|&j| Some(j) != current && prepared.rel[j] >= 0.3)
            .map(|j| (prepared.rel[j], j))
            .collect();
        asks.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        asks.truncate(3);
        asks.sort_by_key(|x| x.1);
        let asks = asks
            .into_iter()
            .map(|(p, j)| {
                let start_msg = self.threads.turns[j].start;
                let (lo, hi) = self.by_msg[start_msg];
                let texts: Vec<Cow<'_, str>> = (lo..hi)
                    .filter(|&i| self.units[i].kind == Kind::User && self.units[i].is_request)
                    .map(|i| self.unit_text(&self.units[i], history))
                    .collect();
                let joined: Vec<&str> = texts.iter().map(Cow::as_ref).collect();
                Ask { turn: j, ask: one_line(&joined.join(" "), CARD_ASK), relevance: py::round(p, 3) }
            })
            .collect();
        Reply { spans, asks }
    }
}

impl PreparedSelection {
    /// Greedy weighted coverage over the already-scored candidates within `budget` tokens.
    pub(crate) fn pick(&self, index: &CuratedIndex, budget: i64) -> Vec<CuratedSpan> {
        if self.scored.is_empty() {
            return Vec::new();
        }
        let mut remaining: Vec<usize> = (0..self.scored.len()).collect();
        let mut picked: Vec<(usize, f64)> = Vec::new();
        let mut covered: FxHashSet<u32> = FxHashSet::default();
        let mut seen: FxHashSet<&str> = FxHashSet::default();
        let mut left = budget;
        while !remaining.is_empty() && picked.len() < MAX_SPANS {
            let mut best: Option<(f64, usize, usize, usize, usize)> = None;
            for (pos, &idx) in remaining.iter().enumerate() {
                let s = &self.scored[idx];
                if s.tokens as i64 > left {
                    continue;
                }
                let (mut new, mut again) = (0.0, 0.0);
                for w in &s.hold {
                    if covered.contains(w) {
                        again += self.idf_of[w];
                    } else {
                        new += self.idf_of[w];
                    }
                }
                let worth = (new + 0.25 * again) * s.factor / (s.tokens as f64).sqrt();
                let better = match best {
                    None => true,
                    Some((bw, bm, bb, bs, _)) => {
                        worth > bw
                            || (worth == bw
                                && (s.msg > bm || (s.msg == bm && (s.block < bb || (s.block == bb && s.start < bs)))))
                    }
                };
                if better {
                    best = Some((worth, s.msg, s.block, s.start, pos));
                }
            }
            let Some((worth, _, _, _, pos)) = best else { break };
            if worth <= 0.0 {
                break;
            }
            let idx = remaining.remove(pos);
            let s = &self.scored[idx];
            if !seen.insert(s.text.as_str()) {
                continue;
            }
            covered.extend(&s.hold);
            left -= s.tokens as i64;
            picked.push((idx, py::round(worth, 4)));
        }
        picked.sort_by_key(|&(idx, _)| {
            let s = &self.scored[idx];
            (s.msg, s.block, s.start)
        });
        picked
            .into_iter()
            .map(|(idx, score)| {
                let s = &self.scored[idx];
                CuratedSpan {
                    msg: s.msg,
                    block: s.block,
                    start: s.start,
                    end: s.end,
                    label: index.label(s.unit),
                    text: s.text.clone(),
                    score,
                    tokens: s.tokens,
                }
            })
            .collect()
    }
}

fn slice_cand_lines(
    unit_text: &str,
    lines: Option<(usize, usize)>,
    bytes: Option<(usize, usize)>,
) -> (usize, usize, Vec<&str>) {
    if let (Some((a, b)), Some((ba, bb))) = (lines, bytes) {
        let chunk = &unit_text[ba.min(unit_text.len())..bb.min(unit_text.len())];
        return (a, b, chunk.split('\n').collect());
    }
    let all: Vec<&str> = unit_text.split('\n').collect();
    let (a, b) = lines.unwrap_or((0, all.len()));
    let sliced = all[a.min(all.len())..b.min(all.len())].to_vec();
    (a, b, sliced)
}

fn trim_bitmask<'t>(
    lines: &[&'t str],
    idf: &[(u32, f64)],
    idf_bit: &FxHashMap<u32, u8>,
    qlex: &QueryLex<'_>,
) -> Vec<&'t str> {
    trim_by_weight(lines, |line| {
        let mut mask = 0u64;
        for_each_term_str(strip_brief_lineno(line), |tok| {
            if let Some(id) = qlex.get(tok) {
                if let Some(&bit) = idf_bit.get(&id) {
                    mask |= 1u64 << bit;
                }
            }
        });
        let mut w = 0.0;
        let mut m = mask;
        while m != 0 {
            let bit = m.trailing_zeros() as usize;
            w += idf[bit].1;
            m &= m - 1;
        }
        w
    })
}

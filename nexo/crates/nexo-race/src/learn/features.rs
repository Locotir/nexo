//! The features of a chunk at a step.

use super::*;

impl Featurizer {
    pub fn by_msg(&self, mi: usize) -> &[usize] {
        self.by_msg.get(mi).map_or(&NO_UNITS[..], |v| &v[..])
    }

    /// Takes in the units the trace gained; returns their range.
    pub fn extend(&mut self, tr: &Tracer, int: &mut Interner) -> std::ops::Range<usize> {
        let start = self.terms.len();
        while self.by_msg.len() < tr.msgs.len() {
            self.by_msg.push(Vec::new());
        }
        for i in start..tr.units.len() {
            let u = &tr.units[i];
            if matches!(u.kind, UKind::Call | UKind::Result) {
                let b = tr.block(i);
                if u.kind == UKind::Call {
                    let input = b.get("input").filter(|v| crate::msg::truthy(Some(v)));
                    let (kind, path, command) = classify(get_str(b, "name"), input);
                    let path = path.filter(|p| !p.is_empty());
                    let program = if kind == Kind::Exec { command.as_deref().and_then(program_of) } else { None };
                    let mut keys = Vec::new();
                    if let Some(p) = &path {
                        keys.push(int.intern(p));
                        if let Some((_, name)) = p.rsplit_once('/') {
                            if textops::len(name) >= 4 {
                                keys.push(int.intern(name));
                            }
                        }
                    }
                    if let Some(pr) = &program {
                        keys.push(int.intern(pr));
                    }
                    let key = path.clone().or(program);
                    let info = Info { kind, path: path.clone(), error: false, keys: set_of(keys), key };
                    self.info.insert(i, info.clone());
                    self.calls.insert(key_of(b.get("id")), info);
                    if let (Some(p), Kind::Write) = (&path, kind) {
                        self.writes.entry(p.clone()).or_default().push(u.msg);
                    }
                } else if let Some(call) = self.calls.get(&key_of(b.get("tool_use_id"))).cloned() {
                    let error = crate::msg::truthy(b.get("is_error"));
                    if let (Some(p), Kind::Read) = (&call.path, call.kind) {
                        self.reads.entry(p.clone()).or_default().push(u.msg);
                    }
                    if let Some(k) = &call.key {
                        self.outcomes.entry((call.kind as u8, k.clone())).or_default().push(u.msg, error);
                    }
                    if let Some(last) = self.req_last_result.last_mut() {
                        *last = u.msg;
                    }
                    self.info.insert(i, Info { error, ..call });
                }
            }
            let cs = unit_chunks(tr, i, int);
            let ts = if u.kind == UKind::Result {
                set_of(cs.iter().flat_map(|c| c.terms.iter().copied()).collect())
            } else if let Some(asked) = marked_request(tr, i) {
                // a request nexo marked: its terms are those of what the person asks now (the stop line names the
                // stopped request's last call, and the parts asked of the stopped request are not this request)
                terms(&asked, int)
            } else {
                cs[0].terms.clone()
            };
            self.whole.push(Chunk {
                start: -1,
                end: -1,
                words: u.words.clone(),
                tokens: u.tokens,
                position: 0.0,
                error: cs.iter().any(|c| c.error),
                terms: ts.clone(),
            });
            self.chunks.push(cs);
            self.by_msg[u.msg].push(i);
            if u.kind == UKind::User && is_request(&tr.unit_text(i)) && self.requests.last() != Some(&u.msg) {
                self.requests.push(u.msg);
                self.req_last_result.push(u.msg);
                let new = ts.iter().filter(|w| !self.seen.contains(w)).count();
                self.novelty.insert(u.msg, new as f64 / ts.len().max(1) as f64);
            }
            if u.kind == UKind::Text && self.answers.last() != Some(&u.msg) {
                self.answers.push(u.msg);
            }
            if matches!(u.kind, UKind::Text | UKind::Call) {
                for &w in &ts {
                    let lst = self.echoed.entry(w).or_default();
                    if lst.last() != Some(&u.msg) {
                        lst.push(u.msg);
                    }
                }
                if self.amsg.as_ref().is_some_and(|a| a.0 != u.msg) {
                    self.flush(int);
                }
                let a = self.amsg.get_or_insert_with(|| (u.msg, Vec::new()));
                a.1.extend(u.words.iter().copied());
            }
            self.seen.extend(ts.iter().copied());
            self.terms.push(ts);
        }
        self.flush(int);
        start..tr.units.len()
    }

    pub(super) fn flush(&mut self, int: &Interner) {
        let Some((msg, ws)) = self.amsg.take() else { return };
        let mut ws = set_of(ws);
        ws.sort_by(|a, b| int.get(*a).cmp(int.get(*b)));
        ws.truncate(60);
        let shared = std::sync::Arc::new(ws.clone());
        for &w in &ws {
            self.mentions.entry(w).or_default().push(msg);
            if ws.len() > 1 {
                self.cowrites.entry(w).or_default().push((msg, shared.clone()));
            }
        }
    }

    pub(super) fn terms_at(&self, tr: &Tracer, msg: usize, kind: UKind) -> FxHashSet<Sym> {
        let mut out = FxHashSet::default();
        for &i in self.by_msg(msg) {
            if tr.units[i].kind == kind {
                out.extend(self.terms[i].iter().copied());
            }
        }
        out
    }

    /// The context of step ``t`` (kept until another step is asked).
    pub fn context(&mut self, tr: &Tracer, t: usize) {
        if self.ctx.as_ref().is_some_and(|c| c.t == t) {
            return;
        }
        let units = &tr.units;
        if self.df_pos > 0 && units[self.df_pos - 1].msg >= t {
            self.df.clear();
            self.df_pos = 0;
        }
        while self.df_pos < units.len() && units[self.df_pos].msg < t {
            for &w in &self.terms[self.df_pos] {
                *self.df.entry(w).or_insert(0) += 1;
            }
            self.df_pos += 1;
        }
        let mut recent = FxHashSet::default();
        for m in t.saturating_sub(RECENT)..t {
            for &i in self.by_msg(m) {
                recent.extend(self.terms[i].iter().copied());
            }
        }
        let k = bisect_left(&self.requests, &t);
        let req = if k > 0 { Some(self.requests[k - 1]) } else { None };
        let request = req.map(|r| self.terms_at(tr, r, UKind::User)).unwrap_or_default();
        let k = bisect_left(&self.answers, &t);
        let answer = if k > 0 { self.terms_at(tr, self.answers[k - 1], UKind::Text) } else { FxHashSet::default() };
        let novelty = req.and_then(|r| self.novelty.get(&r).copied()).unwrap_or(0.0);
        let k = bisect_left(&tr.steps, &t);
        self.ctx = Some(Ctx { t, k, recent, request, answer, n: self.df_pos.max(1) as f64, novelty });
    }

    /// The results on the same thing as unit `i` (its path or program) after it and before `t`: how many,
    /// whether one of them went well, and the message of the last one.
    pub(super) fn same_key_after(&self, i: usize, msg: usize, t: usize) -> (usize, bool, Option<usize>) {
        let Some(info) = self.info.get(&i) else { return (0, false, None) };
        let Some(key) = &info.key else { return (0, false, None) };
        let Some(list) = self.outcomes.get(&(info.kind as u8, key.clone())) else { return (0, false, None) };
        // (the messages are in order: those after `msg` and before `t` are a stretch of them)
        let lo = list.at.partition_point(|&m| m <= msg);
        let hi = list.at.partition_point(|&m| m < t);
        if hi <= lo {
            return (0, false, None);
        }
        (hi - lo, list.good[hi] > list.good[lo], Some(list.at[hi - 1]))
    }

    /// What knowing ``w`` is worth at the step of the current context: its rarity, times 1 if the request,
    /// the last reply or the latest messages name it and [`UNASKED`] if not.
    pub fn worth(&self, w: Sym) -> f64 {
        let ctx = self.ctx.as_ref().expect("context before worth");
        let need = ctx.request.contains(&w) || ctx.recent.contains(&w) || ctx.answer.contains(&w);
        self.idf(ctx, w) * if need { 1.0 } else { UNASKED }
    }

    pub(super) fn idf(&self, ctx: &Ctx, w: Sym) -> f64 {
        (1.0 + ctx.n / (1.0 + *self.df.get(&w).unwrap_or(&0) as f64)).ln()
    }

    pub(super) fn steps_between(tr: &Tracer, a: i64, b: usize) -> usize {
        let hi = bisect_left(&tr.steps, &b);
        let lo = if a < 0 { 0 } else { bisect_right(&tr.steps, &(a as usize)) };
        hi.saturating_sub(lo)
    }

    pub(super) fn echo(&self, tr: &Tracer, c: &Chunk, ctx: &Ctx, created: usize) -> (f64, i64) {
        let (mut strength, mut last) = (0.0, -1i64);
        for &w in &c.terms {
            let Some(ms) = self.echoed.get(&w) else { continue };
            let k = bisect_left(ms, &ctx.t);
            if k > 0 && ms[k - 1] > created {
                let r = self.idf(ctx, w);
                if r >= RARE_IDF {
                    strength += r;
                    last = last.max(ms[k - 1] as i64);
                }
            }
        }
        let _ = tr;
        (strength, last)
    }

    /// The feature vector of chunk ``j`` of unit ``i`` in the current context. `active` is the messages of the
    /// thread the latest request is on, as ranges `a..b` (the engine keeps them).
    pub fn vector(&self, tr: &Tracer, i: usize, j: usize, active: &[(usize, usize)]) -> Vec<f64> {
        self.vector_of(tr, i, &self.chunks[i][j], active)
    }

    /// The feature vector of unit ``i`` as a whole in the current context.
    pub fn unit_vector(&self, tr: &Tracer, i: usize, active: &[(usize, usize)]) -> Vec<f64> {
        self.vector_of(tr, i, &self.whole[i], active)
    }

    pub(super) fn vector_of(&self, tr: &Tracer, i: usize, c: &Chunk, ranges: &[(usize, usize)]) -> Vec<f64> {
        let ctx = self.ctx.as_ref().expect("context before vector");
        let t = ctx.t;
        let u = &tr.units[i];
        let info = self.info.get(&i);
        let cat = info.map(|x| x.kind);
        let path = info.and_then(|x| x.path.as_ref());
        let err = info.is_some_and(|x| x.error);
        let created = Self::steps_between(tr, u.msg as i64, t);
        let npast = bisect_left(&u.uses, &t);
        let since = if npast > 0 { Self::steps_between(tr, u.uses[npast - 1] as i64, t) } else { created };
        // (the messages of a list are in order: the first one after the unit says whether one is before `t`)
        let between = |v: Option<&Vec<usize>>| {
            v.is_some_and(|v| v.get(v.partition_point(|&w| w <= u.msg)).is_some_and(|&w| w < t))
        };
        let stale = u.kind == UKind::Result && path.is_some_and(|p| between(self.writes.get(p)));
        let superseded = u.kind == UKind::Result && path.is_some_and(|p| between(self.reads.get(p)));
        let used =
            if c.start < 0 { npast > 0 } else { c.words.iter().any(|w| u.word_first.get(w).copied().unwrap_or(t) < t) };
        let sum_in =
            |s: &FxHashSet<Sym>| -> f64 { c.terms.iter().filter(|w| s.contains(w)).map(|&w| self.idf(ctx, w)).sum() };
        let rarest = c
            .terms
            .iter()
            .filter(|w| ctx.request.contains(w) || ctx.recent.contains(w) || ctx.answer.contains(w))
            .map(|&w| self.idf(ctx, w))
            .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
            .unwrap_or(0.0);
        let (strength, last) = self.echo(tr, c, ctx, u.msg);
        let since_echo = if last >= 0 { Self::steps_between(tr, last, t) } else { created };
        let reqs_since = bisect_left(&self.requests, &t) as i64 - bisect_right(&self.requests, &u.msg) as i64;
        let f = |b: bool| if b { 1.0 } else { 0.0 };
        let l1 = |x: f64| x.ln_1p();
        let (actr, assoc) = self.memory(tr, c, t);
        // the words this unit still holds last: a reply copying one of them next would be a use of it;
        // a unit whose every word a later output holds too is never the one a reply draws on
        let (mut held, mut seen) = (0usize, 0usize);
        for &w in u.words.iter().take(MAX_LATEST) {
            seen += 1;
            held += usize::from(tr.latest_holder(w) == Some(i));
        }
        let latest_share = if seen > 0 { held as f64 / seen as f64 } else { 0.0 };
        let (same_n, same_ok, same_last) = self.same_key_after(i, u.msg, t);
        let since_key = match same_last {
            Some(m) => Self::steps_between(tr, m as i64, t),
            None => created,
        };
        let keys: &[Sym] = info.map_or(&[], |x| &x.keys[..]);
        let key_in_request = keys.iter().any(|k| ctx.request.contains(k));
        let key_in_talk = keys.iter().any(|k| ctx.recent.contains(k) || ctx.answer.contains(k));
        let active = ranges.is_empty() || ranges.iter().any(|&(a, b)| a <= u.msg && u.msg < b);
        let kreq = bisect_right(&self.requests, &u.msg);
        let last_result = u.kind == UKind::Result && kreq > 0 && self.req_last_result[kreq - 1] == u.msg;
        vec![
            f(u.kind == UKind::Result),
            f(u.kind == UKind::Call),
            f(u.kind == UKind::Thinking),
            f(cat == Some(Kind::Read)),
            f(cat == Some(Kind::Write)),
            f(cat == Some(Kind::Exec)),
            f(cat == Some(Kind::Search)),
            f(!matches!(cat, Some(Kind::Read | Kind::Write | Kind::Exec | Kind::Search))),
            f(err),
            l1(u.tokens as f64),
            l1(created as f64),
            l1(npast as f64),
            l1(since as f64),
            f(stale),
            f(superseded),
            l1(reqs_since as f64),
            l1(if c.start >= 0 { (c.end - c.start) as f64 } else { 0.0 }),
            l1(c.words.len() as f64),
            c.position,
            c.tokens as f64 / u.tokens.max(1) as f64,
            f(used),
            f(c.error),
            l1(sum_in(&ctx.request)),
            l1(sum_in(&ctx.recent)),
            l1(sum_in(&ctx.answer)),
            rarest,
            l1(strength),
            l1(since_echo as f64),
            ctx.novelty,
            actr,
            assoc,
            // added for the need heads (`NAMES` from `K_OLD` on)
            f(u.kind == UKind::User),
            f(u.kind == UKind::Text),
            l1(ctx.k as f64),
            latest_share,
            l1(held as f64),
            l1(same_n as f64),
            f(err && same_ok),
            l1(since_key as f64),
            f(key_in_request),
            f(key_in_talk),
            f(active),
            f(last_result),
        ]
    }

    pub(super) fn memory(&self, tr: &Tracer, c: &Chunk, t: usize) -> (f64, f64) {
        let mut act = self.act.0.lock().unwrap_or_else(|e| e.into_inner());
        if act.as_ref().is_none_or(|a| a.t != t) {
            *act = Some(self.activation(tr, t));
        }
        let Some(a) = act.as_mut() else { return (ACTR_FLOOR, 0.0) };
        let mut best: Option<f64> = None;
        let mut spread: Option<f64> = None;
        for &w in &c.words {
            let k = a.k;
            let v = *a.base.entry(w).or_insert_with(|| self.base(tr, w, t, k));
            if let Some(v) = v {
                best = Some(best.map_or(v, |b| b.max(v)));
            }
            if let Some(&s) = a.spread.get(&w) {
                spread = Some(spread.map_or(s, |b| b.max(s)));
            }
        }
        (best.unwrap_or(ACTR_FLOOR), spread.unwrap_or(0.0))
    }

    pub(super) fn activation(&self, tr: &Tracer, t: usize) -> Act {
        let k = bisect_left(&tr.steps, &t);
        let mut cues: FxHashSet<Sym> = FxHashSet::default();
        if k > 0 {
            for &i in self.by_msg(tr.steps[k - 1]) {
                if matches!(tr.units[i].kind, UKind::Text | UKind::Call) {
                    cues.extend(tr.units[i].words.iter().copied());
                }
            }
        }
        let kr = bisect_left(&self.requests, &t);
        if kr > 0 {
            for &i in self.by_msg(self.requests[kr - 1]) {
                cues.extend(tr.units[i].words.iter().copied());
            }
        }
        let mut spread: FxHashMap<Sym, f64> = FxHashMap::default();
        for c in cues {
            let Some(ev) = self.cowrites.get(&c) else { continue };
            let j = ev.partition_point(|e| e.0 < t);
            if j == 0 {
                continue;
            }
            let share = 1.0 / j as f64;
            for (_, ws) in &ev[j.saturating_sub(MAX_MENTIONS)..j] {
                for &w in ws.iter() {
                    if w != c {
                        *spread.entry(w).or_insert(0.0) += share;
                    }
                }
            }
        }
        Act { t, k, base: FxHashMap::default(), spread }
    }

    pub(super) fn base(&self, tr: &Tracer, w: Sym, t: usize, k: usize) -> Option<f64> {
        let ms = self.mentions.get(&w)?;
        let j = bisect_left(ms, &t);
        if j == 0 {
            return None;
        }
        let s: f64 = ms[j.saturating_sub(MAX_MENTIONS)..j]
            .iter()
            .map(|m| (k as f64 - bisect_left(&tr.steps, m) as f64 + 0.5).powf(-DECAY))
            .sum();
        Some(s.ln())
    }
}

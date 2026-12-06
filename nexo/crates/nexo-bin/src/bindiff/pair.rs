//! Pairing the functions of A with those of B: by name, code, call graph, size and callees, order.

use super::*;

/// How a pair was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    Name,
    Code,
    Graph,
    Shape,
    Callees,
    Order,
    Copies,
}

impl By {
    pub(super) const ALL: [By; 7] = [By::Name, By::Code, By::Graph, By::Shape, By::Callees, By::Order, By::Copies];

    pub(super) fn word(self) -> &'static str {
        match self {
            By::Name => "name",
            By::Code => "code",
            By::Graph => "call graph",
            By::Shape => "size and callees",
            By::Callees => "callees only",
            By::Order => "name and address order",
            By::Copies => "code and address order",
        }
    }
}

/// Which function of A goes with which of B.
pub(super) struct Pairs {
    pub(super) ab: Vec<Option<usize>>,
    pub(super) ba: Vec<Option<usize>>,
    pub(super) by: Vec<Option<By>>,
    /// Pairing was still finding pairs when the rounds ran out.
    pub(super) capped: bool,
}

impl Pairs {
    pub(super) fn join(&mut self, i: usize, j: usize, by: By) {
        self.ab[i] = Some(j);
        self.ba[j] = Some(i);
        self.by[i] = Some(by);
    }
}

/// Two functions may pair unless the files give them different names.
pub(super) fn may_pair(a: &Side, b: &Side, i: usize, j: usize) -> bool {
    match (a.names[i], b.names[j]) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

pub(super) fn pair_up(a: &Side, b: &Side) -> Pairs {
    let mut p = Pairs {
        ab: vec![None; a.funcs.len()],
        ba: vec![None; b.funcs.len()],
        by: vec![None; a.funcs.len()],
        capped: false,
    };
    let mut groups: HashMap<&str, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for (i, n) in a.names.iter().enumerate() {
        if let Some(n) = n {
            groups.entry(n).or_default().0.push(i);
        }
    }
    for (j, n) in b.names.iter().enumerate() {
        if let Some(n) = n {
            groups.entry(n).or_default().1.push(j);
        }
    }
    let mut repeated = Vec::new();
    for (xs, ys) in groups.into_values() {
        if xs.is_empty() || ys.is_empty() {
            continue;
        }
        if let ([x], [y]) = (xs.as_slice(), ys.as_slice()) {
            p.join(*x, *y, By::Name);
            continue;
        }
        // one name more than once (static functions of several files): a copy whose code is unique pairs now
        for &x in &xs {
            let h = a.sums[x].hash;
            let mut same = ys.iter().filter(|&&y| b.sums[y].hash == h);
            if let (Some(&y), None) = (same.next(), same.next()) {
                if xs.iter().filter(|&&x2| a.sums[x2].hash == h).count() == 1 {
                    p.join(x, y, By::Name);
                }
            }
        }
        repeated.push((xs, ys));
    }
    let mut progress = false;
    for _ in 0..MAX_ROUNDS {
        progress = by_key(&mut p, a, b, By::Code, |s, _, i, _| Some(s.sums[i].hash)) > 0
            || by_graph(&mut p, a, b) > 0
            || by_key(&mut p, a, b, By::Shape, |s, on_a, i, p| shape(s, on_a, i, p, true)) > 0
            || by_key(&mut p, a, b, By::Callees, |s, on_a, i, p| shape(s, on_a, i, p, false)) > 0;
        if !progress {
            break;
        }
    }
    p.capped = progress;
    for (xs, ys) in repeated {
        let xs: Vec<usize> = xs.into_iter().filter(|&x| p.ab[x].is_none()).collect();
        let ys: Vec<usize> = ys.into_iter().filter(|&y| p.ba[y].is_none()).collect();
        for (x, y) in xs.into_iter().zip(ys) {
            p.join(x, y, By::Order);
        }
    }
    // copies of one piece of code (such as two `endbr64; ret` stubs), as many on each side: which is
    // which cannot be told and does not change what they do, so they pair in address order
    let mut copies: HashMap<u64, (Vec<usize>, Vec<usize>)> = HashMap::new();
    for i in (0..a.funcs.len()).filter(|&i| p.ab[i].is_none()) {
        copies.entry(a.sums[i].hash).or_default().0.push(i);
    }
    for j in (0..b.funcs.len()).filter(|&j| p.ba[j].is_none()) {
        copies.entry(b.sums[j].hash).or_default().1.push(j);
    }
    for (xs, ys) in copies.into_values() {
        let fits = |(&x, &y): (&usize, &usize)| may_pair(a, b, x, y) && same_data(&a.sums[x].data, &b.sums[y].data);
        if xs.len() == ys.len() && xs.iter().zip(&ys).all(fits) {
            for (x, y) in xs.into_iter().zip(ys) {
                p.join(x, y, By::Copies);
            }
        }
    }
    p
}

/// Pair the functions whose key is unique among the ones not paired yet, on both sides.
pub(super) fn by_key(
    p: &mut Pairs,
    a: &Side,
    b: &Side,
    by: By,
    key: impl Fn(&Side, bool, usize, &Pairs) -> Option<u64>,
) -> usize {
    let count = |s: &Side, on_a: bool, open: &dyn Fn(usize) -> bool| {
        let mut m: HashMap<u64, (usize, usize)> = HashMap::new();
        for i in (0..s.funcs.len()).filter(|&i| open(i)) {
            if let Some(k) = key(s, on_a, i, p) {
                m.entry(k).or_insert((0, i)).0 += 1;
            }
        }
        m
    };
    let ka = count(a, true, &|i| p.ab[i].is_none());
    let kb = count(b, false, &|j| p.ba[j].is_none());
    let found: Vec<(usize, usize)> = ka
        .iter()
        .filter(|(_, &(n, _))| n == 1)
        .filter_map(|(k, &(_, i))| match kb.get(k) {
            Some(&(1, j)) if may_pair(a, b, i, j) => Some((i, j)),
            _ => None,
        })
        .collect();
    for &(i, j) in &found {
        p.join(i, j, by);
    }
    found.len()
}

/// What a function points at, as one number: the imports and named functions, the unnamed ones by
/// the pair they are in; with the size when `sized`. `None` when too little of it is known.
pub(super) fn shape(s: &Side, on_a: bool, i: usize, p: &Pairs, sized: bool) -> Option<u64> {
    let mut ids = s.sums[i].named.clone();
    let mut known = ids.len();
    for &r in &s.sums[i].refs {
        if s.names[r].is_some() {
            continue;
        }
        let paired = if on_a { p.ab[r] } else { p.ba[r].map(|_| r) };
        match paired {
            Some(j) => {
                known += 1;
                ids.push(tagged(20, &j.to_string()));
            }
            None => ids.push(21),
        }
    }
    if known < if sized { 1 } else { 2 } {
        return None;
    }
    ids.sort_unstable();
    ids.dedup();
    let mut h = Fnv::new();
    for id in ids {
        h.push(id);
    }
    if sized {
        h.push(s.sums[i].size);
    }
    Some(h.0)
}

/// Pair what a pair points at and who points at it: the same code points at its functions in the same
/// order; otherwise only one function left on each side pairs. A function proposed twice is left alone.
pub(super) fn by_graph(p: &mut Pairs, a: &Side, b: &Side) -> usize {
    let mut wa: HashMap<usize, Option<usize>> = HashMap::new();
    let mut wb: HashMap<usize, Option<usize>> = HashMap::new();
    let mut propose = |i: usize, j: usize| {
        if !may_pair(a, b, i, j) {
            return;
        }
        let e = wa.entry(i).or_insert(Some(j));
        if *e != Some(j) {
            *e = None;
        }
        let e = wb.entry(j).or_insert(Some(i));
        if *e != Some(i) {
            *e = None;
        }
    };
    for i in 0..a.funcs.len() {
        let Some(j) = p.ab[i] else { continue };
        let (ra, rb) = (&a.sums[i].refs, &b.sums[j].refs);
        if a.sums[i].hash == b.sums[j].hash && ra.len() == rb.len() {
            for (&x, &y) in ra.iter().zip(rb) {
                if p.ab[x].is_none() && p.ba[y].is_none() {
                    propose(x, y);
                }
            }
        } else if let Some((x, y)) = single(ra, rb, p) {
            propose(x, y);
        }
        if let Some((x, y)) = single(&a.callers[i], &b.callers[j], p) {
            propose(x, y);
        }
    }
    let mut found: Vec<(usize, usize)> = wa
        .iter()
        .filter_map(|(&i, &j)| {
            let j = j?;
            (wb.get(&j) == Some(&Some(i))).then_some((i, j))
        })
        .collect();
    found.sort_unstable();
    for &(i, j) in &found {
        p.join(i, j, By::Graph);
    }
    found.len()
}

/// The one function on each side not paired yet, when each side has exactly one.
pub(super) fn single(xs: &[usize], ys: &[usize], p: &Pairs) -> Option<(usize, usize)> {
    pub(super) fn one(mut v: impl Iterator<Item = usize>) -> Option<usize> {
        let first = v.next()?;
        v.all(|z| z == first).then_some(first)
    }
    let x = one(xs.iter().copied().filter(|&x| p.ab[x].is_none()))?;
    let y = one(ys.iter().copied().filter(|&y| p.ba[y].is_none()))?;
    Some((x, y))
}

/// The function `x` of A and `y` of B are the same callee: paired, both unpaired with the same code,
/// or the same name with the same code (a repeated name paired the other way round).
pub(super) fn same_target(p: &Pairs, a: &Side, b: &Side, x: usize, y: usize) -> bool {
    let code = a.sums[x].hash == b.sums[y].hash;
    match (p.ab[x], p.ba[y]) {
        (Some(y2), _) if y2 == y => true,
        (None, None) => code,
        _ => code && a.names[x].is_some() && a.names[x] == b.names[y],
    }
}

/// Every function and data symbol the pair points at is the same one on both sides.
pub(super) fn same_targets(p: &Pairs, a: &Side, b: &Side, i: usize, j: usize) -> bool {
    let (ra, rb) = (&a.sums[i].refs, &b.sums[j].refs);
    ra.len() == rb.len()
        && ra.iter().zip(rb).all(|(&x, &y)| same_target(p, a, b, x, y))
        && same_data(&a.sums[i].data, &b.sums[j].data)
}

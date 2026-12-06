//! The learned heads that score the features.

use super::*;

/// Additive logistic model over binned features.
pub struct Head {
    edges: Vec<Vec<f64>>,
    w: Vec<Vec<f64>>,
    b: f64,
}

impl Head {
    fn from(v: &Value) -> Option<Head> {
        let vecs = |k: &str| -> Option<Vec<Vec<f64>>> {
            v.get(k)?.as_array()?.iter().map(|e| e.as_array()?.iter().map(Value::as_f64).collect()).collect()
        };
        Some(Head { edges: vecs("edges")?, w: vecs("w")?, b: v.get("b")?.as_f64()? })
    }

    pub fn prob(&self, x: &[f64]) -> f64 {
        let mut z = self.b;
        for ((e, wf), &v) in self.edges.iter().zip(&self.w).zip(x) {
            let k = e.partition_point(|&a| a <= v);
            z += wf.get(k).copied().unwrap_or(0.0);
        }
        1.0 / (1.0 + (-z.clamp(-30.0, 30.0)).exp())
    }
}

pub struct Model {
    pub keep: Head,
    pub turn: Option<Head>,
    pub link: Option<Head>,
    turn_share: f64,
    pub link_share: Option<f64>,
    /// The need heads: for a horizon in steps (0: ever), the chance a reply within it draws on a unit
    /// (`Featurizer::unit_vector`), in order of horizon, the one for ever last.
    pub need: Vec<(f64, Head)>,
}

pub(super) fn correct(p: f64, pi: f64) -> f64 {
    p * pi / (p * pi + (1.0 - p) * (1.0 - pi))
}

impl Model {
    pub fn prob(&self, x: &[f64]) -> f64 {
        self.keep.prob(x)
    }

    pub fn turn_prob(&self, x: &[f64]) -> f64 {
        match &self.turn {
            Some(h) => correct(h.prob(x), self.turn_share),
            None => self.prob(x),
        }
    }

    /// The chance a reply within `h` steps (0 or past the longest head: ever) draws on the unit of `x`,
    /// between the two heads around `h` in the log of the horizon; `None` without need heads.
    pub fn need_prob(&self, x: &[f64], h: f64) -> Option<f64> {
        // the heads are sorted by horizon with the ever (0) last: the finite ones first
        let (finite, ever) = self.need.split_at(self.need.partition_point(|(hz, _)| *hz > 0.0));
        let last = ever.first().or(finite.last())?;
        if h <= 0.0 || finite.is_empty() || h >= finite[finite.len() - 1].0 {
            return Some(last.1.prob(x));
        }
        let k = finite.partition_point(|(hz, _)| *hz < h);
        if k == 0 {
            return Some(finite[0].1.prob(x));
        }
        let (h0, p0) = (finite[k - 1].0, finite[k - 1].1.prob(x));
        let (h1, p1) = (finite[k].0, finite[k].1.prob(x));
        let a = (h.ln() - h0.ln()) / (h1.ln() - h0.ln());
        Some(p0 + a * (p1 - p0))
    }
}

/// A model read from its JSON (the shipped one, or one a fit wrote in the same shape).
pub fn model_from(d: &Value) -> Option<Model> {
    let on = d.get("trained_on");
    let share = |k: &str| on.and_then(|o| o.get(k)).and_then(Value::as_f64);
    let head = |k: &str| d.get(k).and_then(Head::from);
    let mut need: Vec<(f64, Head)> = d
        .get("need")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| Some((v.get("h")?.as_f64()?, Head::from(v)?))).collect())
        .unwrap_or_default();
    need.sort_by(|a, b| {
        let key = |h: f64| if h <= 0.0 { f64::INFINITY } else { h };
        key(a.0).total_cmp(&key(b.0))
    });
    Some(Model {
        keep: head("keep")?,
        turn: head("turn"),
        link: head("link"),
        turn_share: share("turn_share").unwrap_or(0.5),
        link_share: share("link_share"),
        need,
    })
}

/// The model shipped with the crate.
pub static MODEL: LazyLock<Model> = LazyLock::new(|| {
    let d: Value = serde_json::from_str(crate::MODEL_JSON).expect("bundled model");
    model_from(&d).expect("bundled model has a keep head")
});

pub fn correct_share(p: f64, pi: f64) -> f64 {
    correct(p, pi)
}

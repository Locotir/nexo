//! The scene: the nodes on the sphere, their edges and the turn that rotates them.

use super::*;

pub(super) struct Scene {
    pub(super) nodes: [[f32; 3]; NODES],
    pub(super) edges: Vec<(usize, usize)>,
}

/// `n` points spread evenly over the unit sphere, a little shaken by the seed.
fn sphere(n: usize, shake: f32, seed: u32) -> Vec<[f32; 3]> {
    let golden = PI * (3.0 - 5.0f32.sqrt());
    (0..n)
        .map(|i| {
            let y = (1.0 - 2.0 * (i as f32 + 0.5) / n as f32 + (unit(seed + i as u32 * 3) - 0.5) * shake)
                .clamp(-0.98, 0.98);
            let r = (1.0 - y * y).sqrt();
            let a = golden * i as f32 + (unit(seed + i as u32 * 3 + 1) - 0.5) * shake * 6.0;
            [r * cos(a), y, r * sin(a)]
        })
        .collect()
}

pub(super) fn scene() -> &'static Scene {
    static S: OnceLock<Scene> = OnceLock::new();
    S.get_or_init(|| {
        let pts = sphere(NODES, 0.25, 40);
        let mut nodes = [[0.0; 3]; NODES];
        nodes.copy_from_slice(&pts);
        // each node is joined to its two nearest ones
        let d2 = |a: &[f32; 3], b: &[f32; 3]| (0..3).map(|k| (a[k] - b[k]) * (a[k] - b[k])).sum::<f32>();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        for i in 0..NODES {
            let mut order: Vec<usize> = (0..NODES).filter(|&j| j != i).collect();
            order.sort_by(|&a, &b| d2(&nodes[i], &nodes[a]).total_cmp(&d2(&nodes[i], &nodes[b])));
            for &j in order.iter().take(2) {
                let e = (i.min(j), i.max(j));
                if !edges.contains(&e) {
                    edges.push(e);
                }
            }
        }
        Scene { nodes, edges }
    })
}

/// The rotation of the figure: a turn around the tilted axis.
pub(super) struct Rot {
    pub(super) c: f32,
    pub(super) s: f32,
    pub(super) ct: f32,
    pub(super) st: f32,
    pub(super) cr: f32,
    pub(super) sr: f32,
}

impl Rot {
    pub(super) fn new(turn: f32) -> Rot {
        let a = turn * TAU;
        Rot { c: cos(a), s: sin(a), ct: cos(TILT), st: sin(TILT), cr: cos(ROLL), sr: sin(ROLL) }
    }

    /// x, y (up) and z (towards the viewer) of `p` turned.
    pub(super) fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let x1 = self.c * p[0] + self.s * p[2];
        let z1 = -self.s * p[0] + self.c * p[2];
        let y2 = self.ct * p[1] - self.st * z1;
        let z2 = self.st * p[1] + self.ct * z1;
        [self.cr * x1 - self.sr * y2, self.sr * x1 + self.cr * y2, z2]
    }
}

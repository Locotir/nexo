//! The generated world: enemies, items and zones, and the data files written from them.

use super::*;

pub(super) const TIER_PCT: [i64; 5] = [100, 120, 145, 175, 210];

pub(super) const CLASSES: [&str; 6] = ["beast", "undead", "humanoid", "critter", "construct", "elemental"];

pub(super) const SLOTS: [&str; 7] = ["head", "body", "hands", "feet", "ring", "trinket", "weapon"];

pub(super) const SYL: [&str; 20] = [
    "ka", "lor", "vex", "mi", "dra", "thu", "sel", "orn", "ish", "gal", "bry", "zen", "ul", "fae", "mor", "quin",
    "tas", "rho", "ven", "ak",
];

pub(super) struct Enemy {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) class: &'static str,
    pub(super) level: i64,
    pub(super) hp: i64,
    pub(super) atk: i64,
    pub(super) bounty: i64,
    pub(super) gold: i64,
}

pub(super) struct Item {
    pub(super) id: String,
    pub(super) slot: &'static str,
    pub(super) weight: i64,
    /// `(code, value)` pairs, written `CODE+value;...` in the data.
    pub(super) effects: Vec<(&'static str, i64)>,
}

pub(super) struct Zone {
    pub(super) id: String,
    pub(super) tier: i64,
    pub(super) biome: &'static str,
    pub(super) danger: i64,
}

pub(super) struct World {
    pub(super) enemies: Vec<Enemy>,
    pub(super) items: Vec<Item>,
    pub(super) zones: Vec<Zone>,
}

pub(super) fn name(r: &mut Rng, parts: usize) -> String {
    (0..parts).map(|_| *r.pick(&SYL)).collect()
}

/// The game's data: 180 enemies, 150 items, 16 zones, always the same.
pub(super) fn world() -> World {
    let mut r = Rng::new(7);
    let mut seen = HashSet::new();
    let mut enemies = Vec::new();
    while enemies.len() < 180 {
        let parts = r.int(2, 3) as usize;
        let n = name(&mut r, parts);
        if !seen.insert(n.clone()) {
            continue;
        }
        let class = *r.pick(&CLASSES);
        let level = r.int(1, 45);
        let kind = *r.pick(&["Warden", "Husk", "Stalker", "Imp", "Golem", "Wisp", "Rat", "Knight"]);
        let title = n[..1].to_uppercase() + &n[1..];
        enemies.push(Enemy {
            name: format!("{title} {kind}"),
            id: n,
            class,
            level,
            hp: 20 + level * r.int(6, 14),
            atk: 2 + level / 2 + r.int(0, 6),
            bounty: r.int(3, 120),
            gold: r.int(1, 400),
        });
    }
    let codes = ["GRD", "LCK", "GLD", "ATK", "DEF", "HP"];
    let mut items = Vec::new();
    while items.len() < 150 {
        let n = name(&mut r, 2)
            + "_"
            + *r.pick(&["ring", "band", "boots", "helm", "charm", "idol", "glove", "mail", "blade"]);
        if !seen.insert(n.clone()) {
            continue;
        }
        let k = r.int(1, 3) as usize;
        let effects = r
            .sample(&codes, k)
            .into_iter()
            .map(|c| {
                let v = match c {
                    "GRD" => r.int(4, 30),
                    "LCK" => r.int(1, 6),
                    "GLD" => r.int(5, 40),
                    "HP" => r.int(5, 50),
                    _ => r.int(1, 9),
                };
                (c, v)
            })
            .collect();
        items.push(Item { id: n, slot: r.pick::<&str>(&SLOTS), weight: r.int(1, 30), effects });
    }
    let mut zones = Vec::new();
    while zones.len() < 16 {
        let n = name(&mut r, 2) + "_" + *r.pick(&["vale", "crypt", "marsh", "spire", "wastes", "hollow"]);
        if !seen.insert(n.clone()) {
            continue;
        }
        zones.push(Zone {
            id: n,
            tier: r.int(0, 4),
            biome: r.pick::<&str>(&["forest", "cave", "swamp", "ruin", "desert"]),
            danger: r.int(1, 9),
        });
    }
    World { enemies, items, zones }
}

pub(super) fn table(header: &str, rows: impl Iterator<Item = String>) -> String {
    let mut s = header.to_string() + "\n";
    for r in rows {
        s += &r;
        s.push('\n');
    }
    s
}

/// The data files, as the game and the harness read them.
pub(super) fn data_files(w: &World) -> [(&'static str, String); 3] {
    [
        (
            "data/enemies.dat",
            table(
                "# id|name|class|level|hp|atk|bounty|gold   (gold: legacy field, kept for old saves)",
                w.enemies.iter().map(|e| {
                    format!("{}|{}|{}|{}|{}|{}|{}|{}", e.id, e.name, e.class, e.level, e.hp, e.atk, e.bounty, e.gold)
                }),
            ),
        ),
        (
            "data/items.dat",
            table(
                "# id|slot|weight|effects",
                w.items.iter().map(|i| {
                    let eff: Vec<String> = i.effects.iter().map(|(c, v)| format!("{c}+{v}")).collect();
                    format!("{}|{}|{}|{}", i.id, i.slot, i.weight, eff.join(";"))
                }),
            ),
        ),
        (
            "data/zones.dat",
            table(
                "# id|tier|biome|danger",
                w.zones.iter().map(|z| format!("{}|{}|{}|{}", z.id, z.tier, z.biome, z.danger)),
            ),
        ),
    ]
}

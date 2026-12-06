//! The book: the cached Gutenberg download and the seeded edits that make the perturbed copy.

use super::*;

pub(super) const BOOK_URL: &str = "https://www.gutenberg.org/cache/epub/2000/pg2000.txt";

pub(super) const BOOK_SHA256: &str = "8a3738c61aa507f2319fad526a886c2de74c17c7ba1d64726c53d3591fa62321";

pub(super) fn cache_file() -> Option<PathBuf> {
    let home = nexo_core::paths::user_home()?;
    Some(home.join("build-cache/bench-data/pg2000.txt"))
}

pub(super) fn cached_ok(p: &Path) -> bool {
    std::fs::read(p).is_ok_and(|b| hex(&b) == BOOK_SHA256)
}

/// The raw book, from the cache or downloaded once; the SHA-256 must match.
pub(super) static DOWNLOAD: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn book_raw() -> Result<String, String> {
    let _one_at_a_time = DOWNLOAD.lock().unwrap_or_else(|e| e.into_inner());
    let path = cache_file().ok_or("no HOME")?;
    if !cached_ok(&path) {
        let dir = path.parent().ok_or("no cache folder")?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let tmp = path.with_extension(format!("part{}", std::process::id()));
        let out = Command::new("curl")
            .args(["-sSL", "-m", "180", "-o"])
            .arg(&tmp)
            .arg(BOOK_URL)
            .output()
            .map_err(|e| format!("cannot run curl: {e}"))?;
        if !out.status.success() {
            return Err(format!("download failed: {}", String::from_utf8_lossy(&out.stderr)));
        }
        if !cached_ok(&tmp) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("the downloaded book does not match SHA-256 {BOOK_SHA256}"));
        }
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).replace('\r', ""))
}

pub(super) fn ready_book() -> Result<(), String> {
    if cache_file().is_some_and(|p| cached_ok(&p)) {
        return Ok(());
    }
    match Command::new("curl").arg("--version").output() {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err("needs curl (or the cached book in ~/build-cache/bench-data) for the Don Quixote text".into()),
    }
}

/// Seed of the perturbation: an edit with several variants draws its variant from a generator
/// seeded with this number and the edit's id, so the book is the same on every machine and run.
pub(super) const SEED: u64 = 0x5155_494a_4f54_4532;

/// One edit of the book. `find` occurs exactly once in the Gutenberg text. A swap replaces it with
/// a variant; an insertion keeps it and appends the variant, a sentence in the book's register that
/// no real edition has.
pub(super) struct Edit {
    pub(super) id: &'static str,
    pub(super) find: &'static str,
    pub(super) insert: bool,
    pub(super) variants: &'static [&'static str],
}

/// Every edit, in the order they apply: three numbers or names that tasks ask for, one name in
/// the thread of the island, three inserted sentences about the island. Few and plausible; the
/// rest of the text is byte-identical to Gutenberg. Questions depend on them, so an answer recalled
/// from the real book is wrong where it matters.
pub(super) const EDITS: [Edit; 7] = [
    Edit {
        id: "windmills",
        find: "treinta o cuarenta molinos de viento",
        insert: false,
        variants: &[
            "veinte o veinticinco molinos de viento",
            "doce o quince molinos de viento",
            "diez o doce molinos de viento",
        ],
    },
    Edit {
        id: "kingdom",
        find: "el reino de Dinamarca o el de Soliadisa",
        insert: false,
        variants: &[
            "el reino de Noruega o el de Soliadisa",
            "el reino de Bohemia o el de Soliadisa",
            "el reino de Escocia o el de Soliadisa",
        ],
    },
    Edit {
        id: "town",
        find: "mil vecinos, que era",
        insert: false,
        variants: &["quinientos vecinos, que era", "setecientos vecinos, que era", "ochocientos vecinos, que era"],
    },
    Edit {
        id: "isle",
        find: "conde fue de la ínsula Firme",
        insert: false,
        variants: &["conde fue de la ínsula Fría", "conde fue de la ínsula Dorada"],
    },
    Edit {
        id: "count",
        find: "tan trabados y desesperados negocios.",
        insert: true,
        variants: &[" Sancho, entre tanto, no hacía sino contar con los dedos los días que le faltaban para ser \
                     gobernador, y decía a media voz que si había de ser ínsula de tierra firme o de agua cercada, \
                     que lo mismo le daba, con tal que tuviese puerta por donde entrar y salir con su jumento."],
    },
    Edit {
        id: "boat",
        find: "por la mesma mentira.",
        insert: true,
        variants: &[
            " Sancho, por su parte, no pensaba sino en la ínsula que su amo le tenía prometida, y \
                     refunfuñaba que más quería un cortijo pequeño en tierra firme que una ínsula grande en las nubes.",
        ],
    },
    Edit {
        id: "wood",
        find: "aunque hay pocos que le parezcan.",
        insert: true,
        variants: &[" Sancho, que escuchaba desde lo apartado, no hacía sino rogar por la salud de su amo, porque sin él se le \
                     acababa la esperanza de la ínsula."],
    },
];

/// The text an edit puts in the book (the variant its seed draws), in full.
pub(super) fn variant(id: &str) -> &'static str {
    let e = EDITS.iter().find(|e| e.id == id).expect("a known edit");
    let h = id.bytes().fold(SEED, |h, b| h.wrapping_mul(0x100_0000_01b3) ^ u64::from(b));
    crate::rng::Rng::new(h).pick::<&str>(e.variants)
}

/// The real book with the edits applied. Fails if an anchor is not found exactly once.
pub(super) fn perturb(raw: &str) -> Result<String, String> {
    let mut out = raw.to_string();
    for e in &EDITS {
        let n = out.matches(e.find).count();
        if n != 1 {
            return Err(format!("edit {}: {:?} occurs {n} times in the book, not once", e.id, e.find));
        }
        let v = variant(e.id);
        out = out.replacen(e.find, &if e.insert { format!("{}{v}", e.find) } else { v.to_string() }, 1);
    }
    Ok(out)
}

/// The perturbed book, the one every grader and every working directory uses.
pub(super) fn book_text() -> Result<String, String> {
    perturb(&book_raw()?)
}

pub(super) fn setup_book(wd: &Path) -> Result<(), String> {
    std::fs::write(wd.join("quijote.txt"), book_text()?).map_err(|e| e.to_string())
}

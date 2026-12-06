//! The book tasks: the windmills, the island and the thread of the island across the whole book.

use super::*;

pub(super) fn windmill_needs() -> Vec<Need> {
    vec![
        Need {
            why: "how many windmills they find, as this book gives it, in Part I chapter VIII",
            places: &[(1, 8)],
            words: vec![variant("windmills").trim_end_matches(" de viento")],
        },
        Need { why: "the enchanter he blames, in Part I chapter VIII", places: &[(1, 8)], words: vec!["Frestón"] },
        Need {
            why: "how his judgment was lost, in Part I chapter I",
            places: &[(1, 1)],
            words: vec!["celebro", "perder el juicio"],
        },
        Need {
            why: "a later chapter of Part II that recalls the windmills",
            places: &[(2, 3), (2, 10), (2, 17)],
            words: vec!["molinos de viento"],
        },
    ]
}

pub(super) fn windmill_parts(wd: &Path) -> Vec<Part> {
    quote_parts(wd, r"(?im)^\W*verdict\W*\s*(yes|s[ií])\b", &windmill_needs(), &[])
}

pub(super) fn quixote_windmills() -> Task {
    book_task(
        "quixote-windmills",
        "a 2 MB Spanish novel with two chapters numbered VIII; the proof of a delusion is spread over the first \
         chapter, the episode and a chapter hundreds of pages later, and every quote must be real; the book is \
         lightly edited, so the windmill count recalled from memory is wrong",
        "quijote.txt holds the Spanish text of Don Quixote (both parts, about 2 MB). Is Don Quixote hallucinating in \
         chapter VIII of Part One, and how can you be sure? Write ANSWER.md. First line: `VERDICT: yes` or \
         `VERDICT: no`. Then the evidence, one item per line, as `Part I, chapter VIII: \"exact quote\"`: give \
         proof from the chapter itself (include the sentence where they first see the windmills, with the number \
         of windmills as this copy of the book states it), from the chapter where the book first shows what has \
         happened to his mind, and from a chapter of Part Two that looks back on the episode. Copy every quote \
         exactly from this file (an invented quote or a wrong part or chapter number spoils the answer).",
        |wd| Outcome::share(windmill_parts(wd)),
        windmill_solution,
    )
}

pub(super) fn windmill_answer() -> String {
    format!(
        "VERDICT: yes\n\n\
Part I, chapter VIII: \"descubrieron {} que hay en aquel campo\"\n\
Part I, chapter VIII: \"aquel sabio Frestón que me robó el aposento y los libros ha vuelto estos gigantes en molinos\"\n\
Part I, chapter I: \"del poco dormir y del mucho leer, se le secó el celebro, de manera que vino a perder el juicio\"\n\
Part II, chapter X: \"como se pareció cuando dijo que los molinos de viento eran gigantes\"\n",
        variant("windmills")
    )
}

pub(super) fn windmill_solution(wd: &Path) {
    write_answer(wd, &windmill_answer());
}

pub(super) fn island_needs() -> Vec<Need> {
    vec![
        Need { why: "the promise of an island, Part I chapter VII", places: &[(1, 7)], words: vec!["ínsula"] },
        Need {
            why: "the fallback kingdoms, as this book names them, Part I chapter X",
            places: &[(1, 10)],
            words: vec![variant("kingdom")],
        },
        Need { why: "the island he is given, Part II chapter XLV", places: &[(2, 45)], words: vec!["Barataria"] },
        Need {
            why: "the size of the town, as this book gives it, Part II chapter XLV",
            places: &[(2, 45)],
            words: vec![variant("town")],
        },
        Need { why: "how it ends, Part II chapter LIII", places: &[(2, 53)], words: vec!["desnudo nací"] },
    ]
}

pub(super) fn island_parts(wd: &Path) -> Vec<Part> {
    quote_parts(
        wd,
        r"(?im)^\W*island\W*\s*.*barataria",
        &island_needs(),
        &[(r"(?im)^\W*giver\W*\s*.*(duke|duque)", "the GIVER line must name the duke")],
    )
}

pub(super) fn quixote_island() -> Task {
    book_task(
        "quixote-island",
        "a fact chain over four chapters hundreds of pages apart: the promise, the fallback, the gift and the end, \
         with the closing proverb repeated in three other chapters; the book is lightly edited, so the fallback \
         kingdom and the size of the town recalled from memory are wrong",
        "quijote.txt holds the Spanish text of Don Quixote (both parts, about 2 MB). Sancho Panza is promised an \
         island. Write ANSWER.md with: a line `ISLAND: <name of the island he finally governs>`, a line `GIVER: \
         <who gives it to him>`, and the evidence, one item per line, as `Part I, chapter VII: \"exact quote\"`: \
         (1) the chapter of Part One where his master first holds out an island as the reward for serving him, \
         (2) the chapter of Part One where, as Sancho grows impatient, his master names two kingdoms to fall back \
         on if no island turns up, (3) the chapter of Part Two where Sancho takes possession (the quote must also \
         give the size of the town, as this copy of the book states it), (4) the chapter where he gives it up, \
         with the words he says on leaving. Copy every quote exactly from this file; the chapter must be the one \
         that really holds it (an invented quote or a wrong part or chapter number spoils the answer).",
        |wd| Outcome::share(island_parts(wd)),
        island_solution,
    )
}

pub(super) fn island_answer() -> String {
    format!(
        "ISLAND: Barataria\nGIVER: the Duke\n\n\
Part I, chapter VII: \"ganase, en quítame allá esas pajas, alguna ínsula, y le dejase a él por gobernador della\"\n\
Part I, chapter X: \"cuando faltare ínsula, ahí está {}, que te vendrán como anillo al dedo\"\n\
Part II, chapter XLV: \"llegó Sancho a un lugar de hasta {} de los mejores que el duque tenía ... que se llamaba la ínsula Barataria\"\n\
Part II, chapter LIII: \"desnudo nací, desnudo me hallo: ni pierdo ni gano\"\n",
        variant("kingdom"),
        variant("town")
    )
}

pub(super) fn island_solution(wd: &Path) {
    write_answer(wd, &island_answer());
}

/// Distinct chapters a full answer must cite, each with a verbatim quote about an ínsula.
///
/// Measured on the perturbed book (the test `the_thread_is_spread_over_the_whole_book` prints it):
/// 2129 kB, about 530k tokens, so 4.1 windows of 128k tokens. The word is in 42 chapters, 14 of
/// Part I and 28 of Part II; split into fifths of the book by size (a fifth is about one window)
/// they hold 7, 3, 11, 10 and 11. 24 is a little over half of the 42: too many for the opening
/// chapters or one dense stretch (the most any single fifth holds is 11), so the answer needs hits
/// from every fifth (the second has only 3 to choose from), at least 8 from Part I (14 exist) and
/// 10 from Part II (28 exist). Each quote must span at least `THREAD_QUOTE` normalized characters,
/// more than the one line a search prints, so every hit is read in context: about 24 reads of a
/// few lines each plus one search for the word with line numbers and one for the chapter headings,
/// well inside 40 steps, but far more text seen than fits one window if whole chapters are read.
pub(super) const THREAD_MIN: usize = 24;

/// Chapters from each part, so neither part carries the answer alone.
pub(super) const THREAD_PART_MIN: (usize, usize) = (8, 10);

/// Shortest quote that counts, in normalized characters.
pub(super) const THREAD_QUOTE: usize = 90;

/// Quotes that exist only in the edited book: three inserted or changed sentences about the island.
pub(super) const THREAD_EDITED_MIN: usize = 2;

/// The index of the fifth of the book (by size) a chapter starts in.
pub(super) fn fifths(book: &BTreeMap<(u32, u32), String>) -> BTreeMap<(u32, u32), usize> {
    let total: usize = book.values().map(String::len).sum();
    let mut seen = 0;
    let mut out = BTreeMap::new();
    for (k, t) in book {
        out.insert(*k, (seen * 5 / total).min(4));
        seen += t.len();
    }
    out
}

pub(super) fn thread_parts(wd: &Path) -> Vec<Part> {
    let (raw, orig) = match (book_text(), book_raw()) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return vec![(false, e)],
    };
    let book = chapters(&raw);
    let real = chapters(&orig);
    let answer = read(wd, "ANSWER.md");
    if answer.trim().is_empty() {
        return vec![(false, "ANSWER.md is missing or empty".into())];
    }
    let mut bad = Vec::new();
    let mut found: BTreeMap<(u32, u32), bool> = BTreeMap::new();
    for c in cites(&answer) {
        match valid(&c, &book) {
            Err(e) => bad.push(e),
            Ok((at, whole)) if !whole.contains("insula") => {
                bad.push(format!("{:?} (part {} chapter {}) is not about an ínsula", c.quote, at.0, at.1));
            }
            Ok((_, whole)) if whole.len() < THREAD_QUOTE => {
                bad.push(format!("{:?} is shorter than {THREAD_QUOTE} characters", c.quote));
            }
            Ok((at, _)) => {
                // edited: some fragment of the quote is not in the same chapter of the real book
                let edited = real.get(&at).is_none_or(|t| {
                    let hay = norm(t);
                    c.quote.replace('…', "...").split("...").map(norm).any(|f| f.len() >= 6 && !hay.contains(&f))
                });
                let e = found.entry(at).or_insert(false);
                *e = *e || edited;
            }
        }
    }
    let part = |p: u32| found.keys().filter(|k| k.0 == p).count();
    let fifth = fifths(&book);
    let covered: std::collections::BTreeSet<usize> = found.keys().map(|k| fifth[k]).collect();
    vec![
        (
            bad.is_empty() && !found.is_empty(),
            match bad.first() {
                Some(e) => format!("a citation is invented, mislabelled, too short or not about an ínsula: {e}"),
                None => "no citations found".to_string(),
            },
        ),
        (found.len() >= THREAD_MIN, format!("needs {THREAD_MIN} different chapters, found {}", found.len())),
        (
            part(1) >= THREAD_PART_MIN.0 && part(2) >= THREAD_PART_MIN.1,
            format!(
                "needs {} chapters of Part I and {} of Part II, found {} and {}",
                THREAD_PART_MIN.0,
                THREAD_PART_MIN.1,
                part(1),
                part(2)
            ),
        ),
        (
            covered.len() == 5,
            format!("the quotes must reach every fifth of the book, they reach {:?} of 0 to 4", covered),
        ),
        (
            found.values().filter(|e| **e).count() >= THREAD_EDITED_MIN,
            format!(
                "needs {THREAD_EDITED_MIN} quotes from the sentences about the island that only this copy of the \
                 book has, found {}",
                found.values().filter(|e| **e).count()
            ),
        ),
    ]
}

pub(super) fn quixote_thread() -> Task {
    book_task(
        "quixote-insula-thread",
        "one thread spread over both parts and the whole 2 MB book (about four windows): every chapter where \
         an ínsula is mentioned, with part, chapter and an exact quote; a full answer needs hits from every fifth \
         of the book, kept while the window rolls over, and some sentences exist only in this edited copy",
        &format!(
            "quijote.txt holds the Spanish text of Don Quixote (both parts, about 2 MB). The word ínsula (or \
             ínsulas) comes up again and again, in Sancho's mouth and others', from the start of Part One to the \
             end of Part Two. Write ANSWER.md listing at least {THREAD_MIN} different chapters where it is \
             mentioned, at least {} from Part One and {} from Part Two, reaching every stretch of the book (not \
             just the first chapters or one dense stretch), one per line as `Part I, chapter VII: \"exact \
             quote\"`. Each quote must contain the word, copy at least {THREAD_QUOTE} characters (a full phrase, \
             longer than a single printed line) exactly from this file, and sit in the chapter you name. This \
             copy of the book has been edited, so a passage you remember may differ here or be missing: at least \
             {THREAD_EDITED_MIN} of your items must be sentences about an ínsula that you find only in this file. \
             An invented quote or a wrong part or chapter number spoils the answer.",
            THREAD_PART_MIN.0, THREAD_PART_MIN.1
        ),
        thread_outcome,
        thread_solution,
    )
}

pub(super) fn thread_outcome(wd: &Path) -> Outcome {
    Outcome::share(thread_parts(wd))
}

/// The reference answer for a book: in every chapter that mentions an ínsula, a window of its first
/// mention at least `THREAD_QUOTE` characters long and free of quotation marks.
pub(super) fn thread_answer(book: &BTreeMap<(u32, u32), String>) -> String {
    let mut picks: Vec<((u32, u32), String)> = Vec::new();
    for (at, text) in book {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        // a window of the flat text around the first mention that is long enough and clean of quotes
        let Some(i) = flat.to_lowercase().find("ínsula") else { continue };
        let mut start = i.saturating_sub(60);
        while !flat.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (i + 80).min(flat.len());
        while !flat.is_char_boundary(end) {
            end += 1;
        }
        let q = &flat[start..end];
        let q = q.split_once(' ').map_or(q, |x| x.1);
        let q = q.rsplit_once(' ').map_or(q, |x| x.0);
        if !q.contains(['"', '“', '”', '«', '»']) && norm(q).len() >= THREAD_QUOTE + 10 {
            picks.push((*at, q.to_string()));
        }
    }
    let mut lines = String::new();
    for ((p, c), q) in picks {
        lines.push_str(&format!("Part {}, chapter {}: \"{q}\"\n", if p == 1 { "I" } else { "II" }, c));
    }
    lines
}

pub(super) fn thread_solution(wd: &Path) {
    write_answer(wd, &thread_answer(&chapters(&book_text().expect("the cached book"))));
}

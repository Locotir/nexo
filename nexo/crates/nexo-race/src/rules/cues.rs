//! The cues that make a line a rule, and the words that keep a line from being one.

use super::*;

/// How the block marks a line the agent wrote itself (a `Rule:` line of its text or of a `note` call): the
/// header above it speaks of what the person asked, and a fact the agent saved is not a request to answer.
/// Without ": " inside: the parts that read the block split a line at the first one.
/// How the block marks a line the agent wrote itself (a `Rule:` line of its text or of a `note` call). The
/// header above it speaks of what the person asked for; a fact the agent saved is not a request, and a model
/// that reads it as one answers it ("yes, it already works that way") before it goes on. No ": " inside:
/// the parts that read the block split a line at the first one.
pub const OWN_NOTE: &str = "your own note (keep to it; it is not a request and needs no answer)";

/// Characters of a rule kept; a longer line is cut there and ends in "…".
pub const RULE_CHARS: usize = 600;
/// A line longer than this needs a strong cue: the weak ones are too common in a plain request.
pub(super) const WEAK_CHARS: usize = 160;

pub(super) const A: &str = "['’]";

/// Cues that make a line a rule wherever they stand, even one that reports a fault ("from now on…",
/// "make sure…", "a partir de ahora…").
pub(super) static FIRM: LazyLock<String> = LazyLock::new(|| {
    [
        format!(r"i (?:do not|don{A}?t|dont) want"),
        format!(r"i{A}d rather|i would rather|i want you to|from now on|make sure"),
        format!(r"not allowed|forbidden|prohibited|must(?:n{A}?t| not)?"),
        r"a partir de ahora|de ahora en adelante|prohibid[oa]s?|deber[ií]as|debes|deb[eé]is|tienes que".into(),
        r"ten[eé]is que|quiero que|no quiero|no vuelvas|no volv[aá]is|no vuelva\b|procura|desde ahora".into(),
        r"en adelante|en lo sucesivo".into(),
        format!(
            r"from here on|going forward|in (?:the )?future|under no circumstances|never ever|(?:has|have) to (?:stay|remain|always|never)|i want (?:every|all|each|no|any)\b|i{A}?d like (?:you )?to"
        ),
        r"no (?:hagas|hag[aá]is|uses|us[eé]is|utilices|ejecutes|escribas|toques|modifiques|borres|cambies|pongas|a[nñ]adas|metas|lances|corras|subas|crees|instales|inventes|expliques|repitas|mezcles)".into(),
    ]
    .join("|")
});
/// Cues that make a line a rule wherever they stand, but are as common in a report of what goes wrong
/// ("every time I run it, it fails", "it returns None instead of an error").
pub(super) static SOFT: LazyLock<String> = LazyLock::new(|| {
    [
        r"every time|whenever|no more|instead of|prefer(?:ably)?|avoid(?:ing)?".to_string(),
        r"stop \w+ing|important(?:ly)?|importante".into(),
        r"hay que|prefiero|ten en cuenta|tened en cuenta|ojo|en vez de|en lugar de|cada vez que".into(),
        r"cuidado con|evita\w*|deja de|dejad de".into(),
    ]
    .join("|")
});
/// Words that report a fault: a line with one is a rule only through a firm cue or a clause that opens
/// with an order ("Never swallow errors"), not through a soft or weak cue ("It only fails on CI").
pub(super) static FAULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:fail(?:s|ed|ing|ures?)?|crash(?:es|ed|ing)?|errors?|errores|broken|bugs?|buggy|panic(?:s|ked|king)?|exceptions?|falla[ns]?|fallando|fall[oó]s?|fallid[oa]s?|rot[oa]s?|peta[ns]?|pet[oó]|no funciona\w*|se cuelga\w*)\b",
    )
    .expect("static pattern")
});
/// Lines that change or withdraw an earlier instruction ("forget the tabs rule", "ya no hace falta…"):
/// kept as rules, after the one they change, so the latest word is in the block. Matched on [`fold`].
pub(super) static WITHDRAW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:forget (?:about )?(?:the|that|my|what|this|those|these|all|it)\b|scratch that|never ?mind|disregard (?:the|that|my|what|this)|ignore (?:the|that|my|this) (?:\w+ )?(?:rule|instruction)s?|no longer (?:need|have|has|must|required|necessary|appl(?:y|ies))|(?:it'?s|it is) (?:fine|ok|okay|allowed) (?:now )?to|feel free to|olvida(?:te|d)? (?:de|lo|la|el|los|las|eso|esa|ese|aquello)\b|olvidate\b|ya no (?:hace falta|es necesario|tienes que|hay que|vale|aplica|cuenta)|no hace falta que|puedes volver a|ya se puede|no need to\b|changed my mind|cambio de idea|cambie de idea|cambio de opinion|cambie de opinion|ignora (?:lo que|eso|lo de|lo anterior|todo lo)|lo de antes|mejor al reves|the other way around)",
    )
    .expect("static pattern")
});
/// "You can now…", "you can use it again", "ya puedes…": a permission that lifts an earlier rule, unless its
/// verb only points at something ("you can see the error in the log"). Matched on [`fold`].
pub(super) static CAN_NOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?P<lead>(?:now|actually),? )?(?:(?:you|we) (?:can|may|are allowed to)|(?P<ya>ya|ahora(?: si)?) (?:puedes|podeis|se puede)) (?P<pre>(?:now|again) )?(?P<verb>[\w']+)(?P<post>[^.!?]*\b(?:now|again|de nuevo|otra vez)\b)?")
        .expect("static pattern")
});
/// Verbs after "you can" that point at something rather than allow it ("you can see…", "ya puedes probarlo").
pub(super) const POINTING: &[&str] = &[
    "see",
    "find",
    "read",
    "look",
    "check",
    "tell",
    "notice",
    "view",
    "watch",
    "try",
    "test",
    "run",
    "open",
    "start",
    "continue",
    "go",
    "proceed",
    "ver",
    "verlo",
    "mirar",
    "mirarlo",
    "leer",
    "encontrar",
    "comprobar",
    "comprobarlo",
    "probar",
    "probarlo",
    "seguir",
    "continuar",
    "empezar",
    "abrir",
    "ejecutar",
    "lanzar",
];
/// Whether ``line`` changes or withdraws an earlier instruction.
pub(super) fn withdraws(line: &str) -> bool {
    let f = fold(line);
    WITHDRAW.is_match(&f)
        || CAN_NOW.captures_iter(&f).any(|c| {
            let verb = c.name("verb").map_or("", |m| m.as_str());
            let timed = ["ya", "lead", "pre", "post"].iter().any(|n| c.name(n).is_some());
            timed && !POINTING.contains(&verb)
        })
}
/// Cues that are a rule only at the head of a clause: "Always run the tests", not "it always fails".
pub(super) const LEAD: &str =
    r"never|always|remember|nunca|siempre|jam[aá]s|recu[eé]rd\w*|recordad|recordar|usa|utiliza|escribe";
/// "Do not": a rule at the head of a clause, after a head word or after "you" ("and don't push", not "we don't have CI").
pub(super) const NEG: &str = r"do not|don['’]?t|dont";
/// Cues that count only in a short line ("only the tests", "keep it short", "sin comentarios").
pub(super) const WEAK: &str =
    r"only|keep|without|rules?|use\b[^.;!?]{1,60}?\b(?:not|instead)|solo|s[oó]lo|[uú]nicamente|sin|solamente";

pub(super) static CUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)\b(?:(?P<strong>{}|{})|(?P<lead>{LEAD})|(?P<neg>{NEG})|(?P<weak>{WEAK}))\b",
        *FIRM, *SOFT
    ))
    .expect("static pattern")
});
pub(super) static FIRM_CUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?i)\b(?:{})\b", *FIRM)).expect("static pattern"));
/// Words that open an order at the head of a clause, besides the task verbs and the lead cues.
pub(super) const ORDER_WORDS: &[&str] =
    &["don't", "dont", "use", "keep", "make", "avoid", "prefer", "stop", "evita", "deja"];
pub(super) static LEAD_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^(?:{LEAD})$")).expect("static pattern"));
/// Fault verbs in the bare form an order gives them ("never panic", "don't crash", "no falles").
pub(super) const BARE_FAULTS: &[&str] = &["fail", "crash", "panic", "break", "error", "falles", "petes", "rompas"];
/// Words a clause may open with before its order ("so never push", "por favor, usa…").
pub(super) const CLAUSE_OPENERS: &[&str] = &[
    "please", "pls", "so", "then", "also", "just", "now", "ok", "okay", "vale", "ahora", "por", "favor", "entonces",
    "luego",
];
/// Words after an opening verb that make it a subject: "Build fails", "Test is broken", "Prueba falla".
pub(super) const NOT_AFTER_ORDER: &[&str] = &[
    "is",
    "was",
    "are",
    "were",
    "has",
    "had",
    "keeps",
    "kept",
    "still",
    "sometimes",
    "randomly",
    "only",
    "step",
    "job",
    "script",
    "output",
    "log",
    "process",
    "es",
    "esta",
    "sigue",
    "solo",
];

/// Whether a clause of ``line`` (between punctuation) opens with an order: a lead cue ("never",
/// "siempre"), "don't", a task verb or another imperative, after any opener words.
pub(super) fn a_clause_opens_with_an_order(line: &str) -> bool {
    let f = fold(line);
    f.split([',', '.', ';', ':', '!', '(', ')', '"']).any(|clause| {
        let words: Vec<&str> = clause
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
            .filter(|w| !w.is_empty())
            .skip_while(|w| CLAUSE_OPENERS.contains(w))
            .collect();
        let Some(&first) = words.first() else { return false };
        let next = words.get(1).copied().unwrap_or("");
        if next == "not" && first == "do" {
            return true;
        }
        // after "never", "always" or "don't" a fault verb in its bare form is the order ("Never panic",
        // "Don't fail silently"); an inflected one is a report ("Always fails on CI")
        let leads = LEAD_WORD.is_match(first) || first == "don't" || first == "dont";
        if leads && BARE_FAULTS.contains(&next) {
            return true;
        }
        let verb = TASK_VERBS.contains(&first) || ORDER_WORDS.contains(&first) || LEAD_WORD.is_match(first);
        verb && !FAULT.is_match(next) && !NOT_AFTER_ORDER.contains(&next)
    })
}

/// Verbs that open a task request ("Implement…", "Ahora ejecuta…"): what follows is the task, and a
/// "must" or "make sure" in it is about the task, not a rule for the rest of the session.
pub(super) const TASK_VERBS: &[&str] = &[
    "implement",
    "add",
    "fix",
    "run",
    "create",
    "write",
    "build",
    "refactor",
    "update",
    "change",
    "rename",
    "move",
    "delete",
    "remove",
    "port",
    "test",
    "check",
    "look",
    "open",
    "read",
    "show",
    "find",
    "explain",
    "review",
    "debug",
    "install",
    "set",
    "deploy",
    "commit",
    "merge",
    "rewrite",
    "finish",
    "continue",
    "start",
    "try",
    "do",
    "let's",
    "lets",
    "go",
    "implementa",
    "anade",
    "arregla",
    "corrige",
    "ejecuta",
    "lanza",
    "crea",
    "haz",
    "cambia",
    "renombra",
    "mueve",
    "borra",
    "elimina",
    "quita",
    "revisa",
    "comprueba",
    "mira",
    "abre",
    "lee",
    "explica",
    "instala",
    "termina",
    "sigue",
    "continua",
    "prueba",
    "vamos",
    "pon",
    "actualiza",
    "refactoriza",
];
/// Words a request may open with before its verb ("Now run…", "Please fix…", "Vale, ahora haz…").
pub(super) const OPENERS: &[&str] = &[
    "now", "please", "pls", "ok", "okay", "then", "next", "also", "and", "so", "first", "finally", "ahora", "vale",
    "por", "favor", "luego", "despues", "y", "primero", "bien", "tambien",
];
/// Cues that hold beyond the task they stand in: a task request with one of them still gives a rule.
pub(super) static STANDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:never|always|from now on|every time|whenever|no more|do not|don['’]?t|dont|nunca|siempre|jam[aá]s|a partir de ahora|de ahora en adelante|cada vez|no (?:hagas|uses|toques|vuelvas|quiero))\b",
    )
    .expect("static pattern")
});

/// Whether ``line`` opens as a task request: an imperative task verb, after any opener words.
pub(super) fn opens_as_task(line: &str) -> bool {
    let f = fold(line);
    let mut words = f
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '\''))
        .filter(|w| !w.is_empty());
    words.find(|w| !OPENERS.contains(w)).is_some_and(|w| TASK_VERBS.contains(&w))
}

/// Words after which "never", "always", "remember" and the Spanish imperatives open a clause.
pub(super) const HEAD_WORDS: &[&str] = &[
    "you", "you'll", "please", "pls", "and", "but", "so", "then", "also", "should", "must", "will", "to", "just", "we",
    "we'll", "por", "favor", "y", "e", "o", "or", "pero", "que", "tambien", "también", "ahora", "now",
];
/// Lead cues that are also a plain third person present ("usa", "escribe"): see [`is_rule`].
pub(super) const AMBIGUOUS_LEADS: &[&str] = &["usa", "utiliza", "escribe"];
/// Words after which "do not" is an order: "and don't push", "you don't push" (not "we don't have CI").
pub(super) const NEG_HEADS: &[&str] = &[
    "you", "please", "pls", "and", "but", "so", "then", "also", "just", "now", "or", "ok", "okay", "y", "o", "pero",
    "vale", "ahora",
];
/// Words after "do not" that make it a description ("don't know", "don't understand").
pub(super) const NOT_ORDERS: &[&str] = &["know", "understand", "see", "get", "think", "care", "worry", "mind"];
/// Replies that only acknowledge.
pub(super) const ACKS: &[&str] = &[
    "ok",
    "okay",
    "okey",
    "k",
    "vale",
    "si",
    "yes",
    "yep",
    "yeah",
    "no",
    "thanks",
    "thank you",
    "thx",
    "ty",
    "gracias",
    "muchas gracias",
    "perfect",
    "perfecto",
    "great",
    "genial",
    "good",
    "bien",
    "muy bien",
    "ok thanks",
    "ok gracias",
    "vale gracias",
    "sounds good",
    "de acuerdo",
    "claro",
    "continue",
    "continua",
    "sigue",
    "go on",
    "go ahead",
    "dale",
    "adelante",
    "done",
    "listo",
    "nice",
    "cool",
];

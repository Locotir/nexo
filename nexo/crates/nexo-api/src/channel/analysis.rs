use super::*;

// ---------------------------------------------------------------- analysis

/// One message with what the analysis worked out.
pub(super) struct Item<'a> {
    conn: usize,
    m: &'a Msg,
    json: Option<Value>,
    beat: Option<String>,
}

pub(super) fn is_tiny(m: &Msg) -> bool {
    if m.opcode != 1 || m.event.as_deref().is_some_and(|e| e != "message") {
        return false;
    }
    let t = m.text.trim();
    let n = t.chars().count();
    n > 0 && n <= TINY && (!(t.starts_with('{') || t.starts_with('[')) || t == "{}" || t == "[]")
}

pub(super) fn shape_name(v: &Value) -> String {
    match v {
        Value::Object(m) if m.is_empty() => "{}".to_string(),
        Value::Object(m) => {
            let mut keys: Vec<&str> = m.keys().map(String::as_str).collect();
            keys.sort_unstable();
            let more = if keys.len() > 4 { ",…" } else { "" };
            format!("{{{}{}}}", keys.iter().take(4).copied().collect::<Vec<_>>().join(","), more)
        }
        Value::Array(_) => "[]".to_string(),
        Value::String(_) => "text".to_string(),
        Value::Number(_) => "number".to_string(),
        Value::Bool(_) => "boolean".to_string(),
        Value::Null => "null".to_string(),
    }
}

/// The value of a discriminator field when it can be one: a short string that is not a token.
pub(super) fn tag<'v>(v: &'v Value, field: &str) -> Option<&'v str> {
    let s = v.get(field)?.as_str()?;
    if s.is_empty() || s.chars().count() > 40 || opaque(s) {
        None
    } else {
        Some(s)
    }
}

/// The field most of the objects carry as a short string with a small set of values.
pub(super) fn discriminator(objs: &[&Value]) -> Option<String> {
    let mut best: Option<(usize, &str)> = None;
    for field in FIELDS {
        let mut values: HashSet<&str> = HashSet::new();
        let mut present = 0;
        for o in objs {
            if let Some(s) = tag(o, field) {
                present += 1;
                values.insert(s);
            }
        }
        if present * 2 > objs.len() && values.len() <= MAX_VALUES && best.map(|(n, _)| present > n).unwrap_or(true) {
            best = Some((present, field));
        }
    }
    best.map(|(_, f)| f.to_string())
}

pub(super) struct Analysis {
    field: Option<String>,
    messages: usize,
    types: Vec<MsgType>,
    beat: Option<Beat>,
    subscribe: Vec<String>,
}

/// Cuts at a character.
pub(super) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A client message as an example: JSON compact with token-like strings hidden, else the text.
pub(super) fn example_text(m: &Msg) -> String {
    let t = m.text.trim();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(mut v) = serde_json::from_str::<Value>(t) {
            hide_opaque(&mut v);
            return cut(&v.to_string(), MAX_EXAMPLE);
        }
    }
    cut(t, MAX_EXAMPLE)
}

pub(super) fn analyze(conns: &[&[Msg]]) -> Analysis {
    // parse, and find the tiny frames that repeat
    let mut items: Vec<Item> = Vec::new();
    let mut tiny: HashMap<(bool, String), usize> = HashMap::new();
    for (c, msgs) in conns.iter().enumerate() {
        for m in msgs.iter() {
            let t = m.text.trim();
            let json = if m.opcode == 1 && (t.starts_with('{') || t.starts_with('[')) {
                serde_json::from_str::<Value>(t).ok()
            } else {
                None
            };
            if is_tiny(m) {
                *tiny.entry((m.send, t.to_string())).or_insert(0) += 1;
            }
            items.push(Item { conn: c, m, json, beat: None });
        }
    }
    // heartbeats that need no discriminator
    for it in items.iter_mut() {
        let m = it.m;
        it.beat = match m.opcode {
            9 if m.event.is_some() => Some("comment".to_string()),
            9 => Some("ping".to_string()),
            10 => Some("pong".to_string()),
            _ => {
                let t = m.text.trim();
                if is_tiny(m) && tiny.get(&(m.send, t.to_string())).copied().unwrap_or(0) >= 3 {
                    Some(format!("\"{t}\""))
                } else if m.event.as_deref().is_some_and(|e| BEAT_WORDS.contains(&e.to_ascii_lowercase().as_str())) {
                    m.event.clone()
                } else {
                    None
                }
            }
        };
    }
    // the discriminator, over the JSON objects that are not heartbeats yet (not for streams: the event name is it)
    let objs: Vec<&Value> = items
        .iter()
        .filter(|i| i.beat.is_none() && i.m.event.is_none())
        .filter_map(|i| i.json.as_ref().filter(|v| v.is_object()))
        .collect();
    let field = discriminator(&objs);
    if let Some(f) = &field {
        for it in items.iter_mut().filter(|i| i.beat.is_none() && i.m.event.is_none()) {
            if let Some(s) = it.json.as_ref().and_then(|v| tag(v, f)) {
                if BEAT_WORDS.contains(&s.to_ascii_lowercase().as_str()) {
                    it.beat = Some(s.to_string());
                }
            }
        }
    }

    // heartbeats
    let mut beats: IndexMap<String, (usize, usize)> = IndexMap::new();
    for it in items.iter().filter(|i| i.beat.is_some()) {
        let e = beats.entry(it.beat.clone().unwrap_or_default()).or_insert((0, 0));
        if it.m.send {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
    }
    let beat = if beats.is_empty() {
        None
    } else {
        let mut list: Vec<(&String, &(usize, usize))> = beats.iter().collect();
        list.sort_by_key(|(_, c)| std::cmp::Reverse(c.0 + c.1));
        let name = list.iter().take(2).map(|(n, _)| n.as_str()).collect::<Vec<_>>().join("/");
        Some(Beat { name, sent: list.iter().map(|(_, c)| c.0).sum(), got: list.iter().map(|(_, c)| c.1).sum() })
    };

    // types
    let mut types: IndexMap<String, MsgType> = IndexMap::new();
    let mut messages = 0;
    for it in items.iter().filter(|i| i.beat.is_none()) {
        messages += 1;
        let m = it.m;
        let mut name = if let Some(e) = &m.event {
            // an event name is the server's text: never a token, never long
            if opaque(e) {
                "(other)".to_string()
            } else {
                cut(e, 40)
            }
        } else if m.opcode == 2 {
            "binary".to_string()
        } else {
            match (&it.json, &field) {
                (Some(v), Some(f)) => tag(v, f).map(str::to_string).unwrap_or_else(|| shape_name(v)),
                (Some(v), None) => shape_name(v),
                _ => "text".to_string(),
            }
        };
        if !types.contains_key(&name) && types.len() >= MAX_TYPES {
            name = "(other)".to_string();
        }
        let t = types.entry(name.clone()).or_insert_with(|| MsgType {
            name,
            sent: 0,
            got: 0,
            shape: Shape::default(),
            binary: m.opcode == 2,
        });
        if m.send {
            t.sent += 1;
        } else {
            t.got += 1;
        }
        if let Some(v) = &it.json {
            t.shape.add(v);
        }
    }
    let mut types: Vec<MsgType> = types.into_values().collect();
    types.sort_by_key(|t| std::cmp::Reverse(t.total()));

    // what the client said right after the open
    let mut subscribe: Vec<String> = Vec::new();
    for c in 0..conns.len() {
        for it in items.iter().filter(|i| i.conn == c && i.beat.is_none()).take(5) {
            if it.m.send && subscribe.len() < 3 {
                let e = example_text(it.m);
                if !e.is_empty() && !subscribe.contains(&e) {
                    subscribe.push(e);
                }
            }
        }
    }
    Analysis { field, messages, types, beat, subscribe }
}

pub(super) fn span_of(spans: &[Option<f64>]) -> Option<f64> {
    let known: Vec<f64> = spans.iter().flatten().copied().collect();
    if known.is_empty() {
        None
    } else {
        Some(known.iter().sum())
    }
}

/// A channel from messages seen on one open connection, for a live follow: the id is `live`, no auth.
pub fn observe(kind: Kind, origin: &str, path: &str, msgs: &[Msg], span: Option<f64>) -> Channel {
    let a = analyze(&[msgs]);
    Channel {
        id: "live".to_string(),
        kind,
        origin: origin.to_string(),
        path: path.to_string(),
        connections: 1,
        auth: Vec::new(),
        field: a.field,
        messages: a.messages,
        span,
        types: a.types,
        beat: a.beat,
        subscribe: a.subscribe,
    }
}

/// Letters and digits stay, every run of anything else becomes one `_`.
pub(crate) fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}

/// Groups the connections by templated path, analyses the messages of each group and names the channels.
/// `all` are the exchanges the connections' `index` points into.
pub fn build(all: &[Exchange], live: &[Live], auths: &[Auth]) -> Vec<Channel> {
    let mut out: Vec<Channel> = Vec::new();
    let mut taken: HashMap<String, usize> = HashMap::new();
    for kind in [Kind::Ws, Kind::Sse] {
        let lives: Vec<&Live> = live.iter().filter(|l| l.kind == kind && l.index < all.len()).collect();
        let xs: Vec<&Exchange> = lives.iter().map(|l| &all[l.index]).collect();
        for g in template::group(&xs) {
            let members: Vec<&Live> = g.members.iter().filter_map(|(i, _)| lives.get(*i).copied()).collect();
            let conns: Vec<&[Msg]> = members.iter().map(|l| l.msgs.as_slice()).collect();
            let a = analyze(&conns);
            let mut used: Vec<usize> = Vec::new();
            for l in &members {
                for i in auth::of_call(&all[l.index], auths) {
                    if !used.contains(&i) {
                        used.push(i);
                    }
                }
            }
            used.sort_unstable();
            let words: Vec<String> = g.path.split('/').map(slug).filter(|w| !w.is_empty()).collect();
            let base =
                format!("{}_{}", kind.name(), if words.is_empty() { "root".to_string() } else { words.join("_") });
            let n = taken.entry(base.clone()).or_insert(0);
            *n += 1;
            let id = if *n == 1 { base } else { format!("{base}_{n}") };
            let spans: Vec<Option<f64>> = members.iter().map(|l| l.span).collect();
            out.push(Channel {
                id,
                kind,
                origin: g.origin.clone(),
                path: g.path.clone(),
                connections: members.len(),
                auth: used,
                field: a.field,
                messages: a.messages,
                span: span_of(&spans),
                types: a.types,
                beat: a.beat,
                subscribe: a.subscribe,
            });
        }
    }
    out
}

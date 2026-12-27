use super::*;

/// Copies onto `base` the value `over` has for each key `said` holds, table into table.
/// A key `over` lacks (unknown to nexo, or left out of an untrusted project) changes nothing.
pub(super) fn overlay(base: &mut toml::Table, over: &toml::Table, said: &toml::Table) {
    for (k, s) in said {
        let Some(o) = over.get(k) else { continue };
        match (s, o, base.get_mut(k)) {
            (toml::Value::Table(s), toml::Value::Table(o), Some(toml::Value::Table(b))) => overlay(b, o, s),
            _ => {
                base.insert(k.clone(), o.clone());
            }
        }
    }
}

/// The keys of a config file (`config.toml`, `team.toml`) that nexo does not read (a typo, a section that does not exist, a
/// setting since retired), said in one line; None when it reads them all. Nothing stops for them:
/// the file still loads, but a setting that silently does nothing is worse than a warning.
pub fn unread_keys<T: Serialize>(text: &str, parsed: &T) -> Option<String> {
    let raw: toml::Table = toml::from_str(text).ok()?;
    let toml::Value::Table(read) = toml::Value::try_from(parsed).ok()? else {
        return None;
    };
    let mut out = Vec::new();
    unread_in(&raw, &read, "", &mut out);
    if out.is_empty() {
        return None;
    }
    let (it, does) = if out.len() == 1 { ("it", "it does") } else { ("them", "they do") };
    Some(format!("{}: nexo does not read {it}, so {does} nothing", out.join(", ")))
}

pub(super) fn unread_in(raw: &toml::Table, read: &toml::Table, at: &str, out: &mut Vec<String>) {
    for (k, v) in raw {
        let path = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
        match (v, read.get(k)) {
            (toml::Value::Table(r), Some(toml::Value::Table(s))) => unread_in(r, s, &path, out),
            (toml::Value::Array(r), Some(toml::Value::Array(s))) => {
                for (i, (a, b)) in r.iter().zip(s).enumerate() {
                    if let (toml::Value::Table(a), toml::Value::Table(b)) = (a, b) {
                        unread_in(a, b, &format!("{path}[{i}]"), out);
                    }
                }
            }
            (_, Some(_)) => {}
            // the config file that 0.3.5 to 0.3.7 wrote has this section, empty: nothing is lost with it
            (toml::Value::Table(t), None) if path == "voice" && t.is_empty() => {}
            (_, None) => {
                let near = read.keys().filter(|s| near(k, s)).min_by_key(|s| crate::edit_distance(k, s));
                out.push(match near {
                    Some(s) => format!("{path} (did you mean {s}?)"),
                    None if k.contains("curator") || k == "spec" => {
                        format!("{path} (the curator's settings are [context] curator_spec)")
                    }
                    None => path,
                });
            }
        }
    }
}

/// The settings that take one word of a short list and read any other as the first, which is their default.
const WORDS: &[(&str, &str, &[&str])] = &[
    ("agent", "on_limit", &["checkpoint", "ask"]),
    ("ui", "detail", &["quiet", "full"]),
    ("ui", "tab_progress", &["auto", "on", "off", "true", "false", "yes", "no"]),
    ("ui", "figure", &["galaxy", "constellation", "none"]),
];

/// The words of a config file that nexo does not know (`on_limit = "aks"`), each with the default; None when it
/// knows them all.
pub(super) fn unread_words(said: &toml::Table) -> Option<String> {
    let mut out = Vec::new();
    for (section, key, words) in WORDS {
        let Some(word) = said.get(*section).and_then(|s| s.get(key)).and_then(toml::Value::as_str) else { continue };
        if !words.iter().any(|w| word.trim().eq_ignore_ascii_case(w)) {
            out.push(format!("{section}.{key} = {word:?} is none of {} (default: {})", words.join(", "), words[0]));
        }
    }
    (!out.is_empty()).then(|| out.join("; "))
}

/// Two keys close enough that one is likely a slip for the other.
pub(super) fn near(a: &str, b: &str) -> bool {
    crate::edit_distance(a, b) <= 2.max(a.len().min(b.len()) / 5)
}

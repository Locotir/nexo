//! `nexo providers` and `nexo models`.

use super::*;

/// `nexo providers [--all] [--json]`: the providers in use (presets,
/// configured, and directory entries with a key), or with `--all` every one
/// nexo knows.
pub fn print_providers(cfg: &Config, all: bool, json: bool) -> i32 {
    let presets = nexo_providers::presets();
    let mut rows: Vec<(String, ProviderConfig, &str)> = cfg
        .providers
        .iter()
        .map(|(n, p)| {
            let origin = if presets.contains_key(n) {
                "preset"
            } else if nexo_providers::directory::get(n).is_some() {
                "directory"
            } else {
                "configured"
            };
            (n.clone(), p.clone(), origin)
        })
        .collect();
    if all {
        for e in nexo_providers::directory::all() {
            if !cfg.providers.contains_key(e.id) && nexo_providers::directory::alias(e.id).is_none() {
                let mut p = e.to_config();
                p.auth = Some(e.id.to_string());
                rows.push((e.id.to_string(), p, "directory"));
            }
        }
    }
    if json {
        let list: Vec<serde_json::Value> = rows
            .iter()
            .map(|(n, p, origin)| {
                serde_json::json!({
                    "name": n,
                    "origin": origin,
                    "protocol": p.protocol,
                    "base_url": p.base_url,
                    "key_env": p.api_key_env,
                    "login": p.login,
                    "key": crate::account::key_source(n, p),
                    "ready": p.ready(n),
                    "default_model": p.default_model.clone().or_else(|| p.models.first().cloned()),
                    "models": p.models,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
        return 0;
    }
    println!(
        "{:<16} {:<17} {:<20} {:<22} {:<24} base url",
        "provider", "protocol", "key", "key variable / login", "default model"
    );
    for (name, p, origin) in &rows {
        let var = match (&p.api_key_env, &p.login, &p.api_key_cmd) {
            (Some(v), Some(l), _) => format!("{v} | login {l}"),
            (Some(v), None, _) => v.clone(),
            (None, Some(l), _) => format!("login {l}"),
            (None, None, Some(c)) => format!("$({c})"),
            _ => "-".into(),
        };
        let model = p.default_model.clone().or_else(|| p.models.first().cloned()).unwrap_or_default();
        println!(
            "{:<16} {:<17} {:<20} {:<22} {:<24} {}{}",
            shorten(name, 16),
            p.protocol,
            shorten(&crate::account::key_source(name, p), 20),
            shorten(&var, 22),
            shorten(&model, 24),
            p.base_url,
            if *origin == "configured" { " (configured)" } else { "" }
        );
    }
    if !all {
        println!(
            "\n`nexo providers --all` lists every provider nexo knows ({} more); `nexo guide` explains the setup",
            { nexo_providers::directory::all().iter().filter(|e| !cfg.providers.contains_key(e.id)).count() }
        );
    }
    0
}

pub(super) fn shorten(s: &str, n: usize) -> String {
    nexo_core::mail::clip(s, n)
}

// Provider errors may contain arbitrary remote text, including reflected credentials.
// Only display locally defined categories and numeric HTTP status here.
fn models_error_summary(error: &nexo_core::error::ProviderError) -> String {
    let status = error.status.map(|s| format!(", HTTP {s}")).unwrap_or_default();
    format!("{}{status}", error.kind.phrase())
}

fn catalogue_failure(error: &nexo_core::error::ProviderError) -> String {
    format!(
        "catalogue not refreshed: {}; check connectivity and retry `nexo models --refresh`",
        models_error_summary(error)
    )
}

fn provider_list_failure(error: &nexo_core::error::ProviderError) -> String {
    format!(
        "(the provider's list is not available: {}; check provider setup with `nexo doctor`)",
        models_error_summary(error)
    )
}

/// The limits of every model known under `name`: the configured ones, the
/// catalogue's and the provider's, with prices and limits resolved the way the
/// agent resolves them.
pub async fn print_models(cfg: &Config, provider: Option<&str>, refresh: bool, json: bool) -> anyhow::Result<i32> {
    // with --json the notes go to stderr, so stdout holds only the list
    macro_rules! say {
        ($($t:tt)*) => {
            if json { eprintln!($($t)*) } else { println!($($t)*) }
        };
    }
    use nexo_providers::catalogue;
    let name = match provider {
        Some(p) => p.to_string(),
        None => cfg
            .pick()
            .map(|(p, _)| p)
            .ok_or_else(|| anyhow::anyhow!("no provider can be used; `nexo doctor` says why"))?,
    };
    let p: &ProviderConfig = cfg.providers.get(&name).ok_or_else(|| anyhow::anyhow!("unknown provider {name:?}"))?;
    if refresh && nexo_core::env::env_flag("NEXO_NO_CATALOGUE_FETCH") {
        say!("catalogue fetching is off (NEXO_NO_CATALOGUE_FETCH)");
    } else if refresh {
        match catalogue::refresh().await {
            Ok(c) => say!(
                "catalogue refreshed: {} providers, cached at {}",
                c.providers.len(),
                catalogue::cache_file().display()
            ),
            Err(e) => say!("{}", catalogue_failure(&e)),
        }
    } else if let Some(age) = catalogue::cache_age() {
        say!("catalogue: cached {} day(s) ago ({})", age.as_secs() / 86_400, catalogue::cache_file().display());
    } else {
        say!("catalogue: not fetched yet (`nexo models --refresh`)");
    }
    // Explicit invocation may fetch this one configured route. Reuse the same store and
    // effective choices as /model, including its offline/ID-only handling.
    if p.ready(&name) {
        let client = nexo_providers::Client::new(nexo_providers::registry());
        match tokio::time::timeout(std::time::Duration::from_secs(20), client.list_models(p)).await {
            Ok(Ok(list)) => nexo_providers::modellist::remember(&name, p, list),
            Ok(Err(e)) => say!("{}", provider_list_failure(&e)),
            Err(_) => say!("(the provider's list did not answer in time; using cached choices)"),
        }
    } else {
        say!("(no key for {name}: the provider's list is not asked for; {})", crate::account::how_to_unlock(&name, p));
    }
    let snapshot = nexo_providers::modellist::Snapshot::load();
    let vendor_stale = snapshot.is_stale(&name, p);
    let vendor = Some(snapshot.models(&name, p));
    let cat = catalogue::cached();
    let names = if p.ready(&name) {
        nexo_providers::modellist::choices(cfg)
            .into_iter()
            .filter(|(n, _)| n == &name)
            .map(|(_, m)| m)
            .collect::<Vec<_>>()
    } else {
        p.models.clone()
    };
    let source_kind = |source: &str| -> &'static str {
        if source.starts_with("override") {
            "override"
        } else if source.starts_with("vendor") {
            if vendor_stale {
                "cache"
            } else {
                "live"
            }
        } else if source.starts_with("catalogue") {
            "models.dev"
        } else if source.starts_with("preset") {
            "bundled"
        } else if source.starts_with("config") {
            "config"
        } else if source == "unknown" {
            "unknown"
        } else {
            "provider"
        }
    };
    let model_status = |m: &str, detail: Option<&nexo_core::ModelInfo>| -> &'static str {
        let deprecated = detail.is_some_and(|d| d.deprecated)
            || cat.as_ref().and_then(|c| c.lookup(&name, m)).is_some_and(|e| e.retired);
        if deprecated {
            "deprecated"
        } else if vendor_stale && detail.is_some() {
            "stale"
        } else {
            "available"
        }
    };
    if json {
        let list: Vec<serde_json::Value> = names
            .iter()
            .map(|m| {
                let l = nexo_agent::limits::resolve(&name, p, m, vendor);
                let detail = snapshot.detail(&name, p, m);
                let opts = nexo_providers::efforts::resolve(p, m, detail.as_ref());
                serde_json::json!({
                    "efforts": opts.levels,
                    "default_effort": opts.default,
                    "provider": name,
                    "model": m,
                    "context_window": l.context_window,
                    "max_output": l.max_output,
                    "pricing": l.pricing.map(|pr| serde_json::json!({
                        "input": pr.input, "output": pr.output,
                        "cache_read": pr.cache_read, "cache_write": pr.cache_write,
                    })),
                    "source": l.source,
                    "source_kind": source_kind(&l.source),
                    "status": model_status(m, detail.as_ref()),
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
        return Ok(0);
    }
    println!(
        "{:<40} {:>9} {:>8} {:>8} {:>8} {:>8}  source / efforts",
        "model", "context", "output", "in", "out", "cache"
    );
    for m in &names {
        let l = nexo_agent::limits::resolve(&name, p, m, vendor);
        let detail = snapshot.detail(&name, p, m);
        let status = model_status(m, detail.as_ref());
        let badge = match status {
            "deprecated" => " [deprecated]",
            "stale" => " [stale]",
            _ => "",
        };
        let k = |v: Option<u32>| v.map(|n| format!("{}k", n / 1000)).unwrap_or_else(|| "-".into());
        let (i, o, c) = match l.pricing {
            Some(pr) => (format!("{:.3}", pr.input), format!("{:.3}", pr.output), format!("{:.3}", pr.cache_read)),
            None => ("-".into(), "-".into(), "-".into()),
        };
        println!(
            "{:<40} {:>9} {:>8} {:>8} {:>8} {:>8}  {}{} / {}",
            shorten(m, 40),
            k(l.context_window),
            k(l.max_output),
            i,
            o,
            c,
            l.source,
            badge,
            nexo_providers::efforts::resolve(p, m, detail.as_ref()).levels.unwrap_or_default().join(",")
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::error::{ErrorKind, ProviderError};

    #[test]
    fn models_errors_never_display_remote_messages() {
        let secret = "opaque-Z9q4v2-example";
        let e = ProviderError::from_http(401, &format!("rejected {secret}\u{1b}[31m"));
        for output in [catalogue_failure(&e), provider_list_failure(&e)] {
            assert!(!output.contains(secret));
            assert!(!output.contains('\u{1b}'));
            assert!(output.contains("key missing or rejected"));
            assert!(output.contains("HTTP 401"));
        }
        let e = ProviderError::new(ErrorKind::Network, secret);
        assert_eq!(models_error_summary(&e), "network error");
        assert!(catalogue_failure(&e).contains("--refresh"));
        assert!(provider_list_failure(&e).contains("nexo doctor"));
    }
}

use super::*;

/// The models a provider lists: its default and the others set up for it.
pub(super) fn listed(cfg: &ProviderConfig) -> impl Iterator<Item = &str> {
    cfg.default_model.iter().chain(cfg.models.iter()).map(String::as_str)
}

/// Where a model asked for without a provider runs: `Ok(None)` on the conversation's provider (it lists
/// the model, or nobody does), `Ok(Some(name))` on the one other provider that lists it, `Err(names)`
/// when several others do. Names match exactly, ignoring ASCII case.
#[cfg(test)]
pub(super) fn provider_of<'a>(
    model: &str,
    main: (&str, &ProviderConfig),
    providers: &'a std::collections::BTreeMap<String, ProviderConfig>,
) -> Result<Option<&'a str>, Vec<&'a str>> {
    provider_of_with(model, main, providers, &nexo_providers::modellist::Snapshot::default())
}

pub(super) fn provider_of_with<'a>(
    model: &str,
    main: (&str, &ProviderConfig),
    providers: &'a std::collections::BTreeMap<String, ProviderConfig>,
    catalog: &nexo_providers::modellist::Snapshot,
) -> Result<Option<&'a str>, Vec<&'a str>> {
    let has = |n: &str, c: &ProviderConfig| {
        let model = nexo_core::fast::option_base(c, model).unwrap_or(model);
        let preset = !nexo_providers::codex::authoritative(c, catalog.has_list(n, c));
        listed(c)
            .filter(|_| preset)
            .chain(catalog.ids(n, c).iter().map(String::as_str))
            .any(|m| m.eq_ignore_ascii_case(model))
    };
    if has(main.0, main.1) {
        return Ok(None);
    }
    let on: Vec<&str> =
        providers.iter().filter(|(n, c)| n.as_str() != main.0 && has(n, c)).map(|(n, _)| n.as_str()).collect();
    match on.len() {
        0 => Ok(None),
        1 => Ok(Some(on[0])),
        _ => Err(on),
    }
}

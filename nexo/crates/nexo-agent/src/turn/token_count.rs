//! Text tokenizer counts where a published model encoding exists. Other models
//! keep a calibrated estimate; image payloads must never be tokenized as base64.
use nexo_core::{ModelRequest, Part};

pub(super) fn estimate(req: &ModelRequest, ratio: Option<f64>) -> u64 {
    let model = req.model.rsplit('/').next().unwrap_or(&req.model);
    let Some(bpe) = tokenizer(model) else {
        return super::window_fit::provider_tokens(
            super::start::fixed_tokens(&req.system, &req.tools)
                .saturating_add(nexo_core::message::estimate_tokens(&req.messages)),
            ratio,
        );
    };
    let text = |s: &str| bpe.encode_ordinary(s).len() as u64;
    fn parts(ps: &[Part], text: &impl Fn(&str) -> u64) -> u64 {
        ps.iter()
            .map(|p| match p {
                Part::Text { text: s } => text(s),
                Part::ToolCall { name, args, .. } => text(name) + text(&args.to_string()) + 8,
                Part::ToolResult { content, .. } => parts(content, text) + 8,
                Part::Image { .. } => nexo_core::message::MEDIA_TOKENS,
                Part::Reasoning { .. } | Part::RedactedReasoning { .. } => 0,
            })
            .sum()
    }
    text(&req.system)
        + text(&serde_json::to_string(&req.tools).unwrap_or_default())
        + req.messages.iter().map(|m| 4 + parts(&m.content, &text)).sum::<u64>()
        + 3
}

fn tokenizer(model: &str) -> Option<&'static tiktoken_rs::CoreBPE> {
    use tiktoken_rs::tokenizer::{get_tokenizer, Tokenizer};
    Some(match get_tokenizer(model)? {
        Tokenizer::O200kBase => tiktoken_rs::o200k_base_singleton(),
        Tokenizer::O200kHarmony => tiktoken_rs::o200k_harmony_singleton(),
        Tokenizer::Cl100kBase => tiktoken_rs::cl100k_base_singleton(),
        Tokenizer::P50kBase => tiktoken_rs::p50k_base_singleton(),
        Tokenizer::P50kEdit => tiktoken_rs::p50k_edit_singleton(),
        Tokenizer::R50kBase => tiktoken_rs::r50k_base_singleton(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::Message;
    #[test]
    fn dense_multilingual_json_is_not_four_characters_per_token() {
        let payload =
            serde_json::json!({"data": "漢字こんにちは".repeat(2000), "code": "x+=1;".repeat(2000)}).to_string();
        let req = ModelRequest::new("gpt-4o", "", vec![Message::user(payload.clone())]);
        let before = nexo_core::message::estimate_tokens(&req.messages);
        let after = estimate(&req, None);
        let exact_text = tiktoken_rs::get_bpe_from_model("gpt-4o").unwrap().encode_ordinary(&payload).len() as u64;
        assert!(after > before * 19 / 10, "before={before}, after={after}");
        assert_eq!(after, exact_text + 8);
    }
}

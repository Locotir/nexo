//! One wire model read into an `Entry`, and the ids that are not chat models.

use super::*;

pub(super) fn entry_of(m: raw::Model) -> Entry {
    let num = |s: &raw::Scalar| s.as_f64().filter(|x| x.is_finite() && *x >= 0.0);
    let int = |s: &raw::Scalar| s.as_u64().filter(|x| *x > 0 && *x <= u32::MAX as u64).map(|x| x as u32);
    let pricing = m.cost.0.as_ref().and_then(|c| {
        let p = Pricing {
            input: num(&c.input).unwrap_or(0.0),
            output: num(&c.output).unwrap_or(0.0),
            cache_read: num(&c.cache_read).unwrap_or(0.0),
            cache_write: num(&c.cache_write).unwrap_or(0.0),
            cache_write_1h: 0.0,
            long: c.context_over_200k.0.as_ref().and_then(|t| long_tier(t, num(&c.cache_read), num(&c.cache_write))),
        };
        // a free model is a price too: input and output present, both 0
        (p.is_known() || (c.input.present() && c.output.present())).then_some(p)
    });
    let limit = m.limit.0.unwrap_or_default();
    let modalities = m.modalities.0.unwrap_or_default();
    Entry {
        name: m.name.as_str().map(String::from),
        pricing,
        context: int(&limit.context),
        output: int(&limit.output),
        reasoning: m.reasoning.as_bool(),
        tools: m.tool_call.as_bool(),
        vision: modalities.input.has("image"),
        text_out: modalities.output.has("text"),
        released: m.release_date.as_str().map(String::from),
        retired: m.status.as_str() == Some("deprecated"),
    }
}

/// The rates models.dev gives for a prompt over 200K tokens (`cost.context_over_200k`): its input and output must be
/// there, and a cache rate it leaves out stays the base one rather than becoming free.
pub(super) fn long_tier(t: &raw::Tier, base_read: Option<f64>, base_write: Option<f64>) -> Option<LongTier> {
    let num = |s: &raw::Scalar| s.as_f64().filter(|x| x.is_finite() && *x >= 0.0);
    Some(LongTier {
        above: 200_000,
        input: num(&t.input)?,
        output: num(&t.output)?,
        cache_read: num(&t.cache_read).or(base_read).unwrap_or(0.0),
        cache_write: num(&t.cache_write).or(base_write).unwrap_or(0.0),
    })
}

/// Whether an id names something that is not a chat model (images, video, speech, embeddings...).
pub fn looks_like_non_chat(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    if ["imagine", "embed", "dall-e", "multi-agent"].iter().any(|k| id.contains(k)) {
        return true;
    }
    id.split(['-', '_', '/', '.', ':', '@']).any(|t| {
        matches!(
            t,
            "image"
                | "video"
                | "tts"
                | "whisper"
                | "transcribe"
                | "moderation"
                | "rerank"
                | "realtime"
                | "sora"
                | "veo"
        )
    })
}

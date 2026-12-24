//! Our messages as the protocol takes them.

use nexo_core::{ImageSource, Message, Part, Role};
use serde_json::{json, Value};

/// The message as the protocol takes it, and whether a thinking block of another model was left out.
pub(super) fn convert(m: &Message, model: &str) -> (Value, bool) {
    let mut dropped = false;
    let role = match m.role {
        Role::User => "user",
        Role::Assistant => "assistant",
    };
    let mut content = Vec::new();
    for p in &m.content {
        match p {
            Part::Text { text } => {
                // a text block of blanks only is a 400 ("text content blocks must contain non-whitespace text")
                if !text.trim().is_empty() {
                    content.push(json!({"type": "text", "text": text}));
                }
            }
            p if p.is_foreign_reasoning(model) => dropped = true,
            Part::Reasoning { text, signature, .. } => {
                // the protocol only takes a thinking block back with its signature
                if let Some(sig) = signature {
                    content.push(json!({"type": "thinking", "thinking": text, "signature": sig}));
                }
            }
            Part::RedactedReasoning { data, .. } => content.push(json!({"type": "redacted_thinking", "data": data})),
            Part::ToolCall { id, name, args } => {
                content.push(json!({"type": "tool_use", "id": id, "name": name, "input": args}))
            }
            Part::ToolResult { call_id, content: c, is_error, .. } => {
                let c = crate::result_parts(c);
                // a result with pictures is a list of blocks, the rest a plain string. A failed one goes without them:
                // with `is_error` any block but text is a 400, and it would come back with every later request
                let body = if !is_error && c.iter().any(|p| matches!(p, Part::Image { .. })) {
                    let blocks: Vec<Value> = c
                        .iter()
                        .filter_map(|p| match p {
                            // a blank text block is a 400 here as well, and the image keeps the list from being empty
                            Part::Text { text } if !text.trim().is_empty() => {
                                Some(json!({"type": "text", "text": text}))
                            }
                            Part::Image { source } => Some(json!({"type": "image", "source": image_source(source)})),
                            _ => None,
                        })
                        .collect();
                    Value::Array(blocks)
                } else {
                    let text = crate::result_text(&c);
                    Value::String(if *is_error && text.trim().is_empty() { "failed".into() } else { text })
                };
                let mut r = json!({"type": "tool_result", "tool_use_id": call_id, "content": body});
                if *is_error {
                    r["is_error"] = json!(true);
                }
                content.push(r);
            }
            Part::Image { source } => content.push(json!({"type": "image", "source": image_source(source)})),
        }
    }
    if content.is_empty() {
        content.push(json!({"type": "text", "text": "(empty)"}));
    }
    (json!({"role": role, "content": content}), dropped)
}

pub(super) fn image_source(s: &ImageSource) -> Value {
    match s {
        ImageSource::Base64 { media_type, data } => json!({"type": "base64", "media_type": media_type, "data": data}),
        ImageSource::Url { url } => json!({"type": "url", "url": url}),
    }
}

#[cfg(test)]
mod nested_result_tests {
    #[test]
    fn nested_tool_result_images_are_preserved() {
        let mut m = crate::nested_image_result();
        let nexo_core::Part::ToolResult { is_error, .. } = &mut m.content[0] else { panic!() };
        *is_error = false;
        let (v, _) = super::convert(&m, "model");
        let r = &v["content"][0];
        assert_eq!(r["tool_use_id"], "outer");
        assert!(r.get("is_error").is_none());
        assert_eq!(r["content"][1]["text"], "nested");
        assert_eq!(r["content"][2]["source"]["url"], "https://example.invalid/p.png");
        assert_eq!(r["content"][3]["text"], "after");
    }

    /// Claude's API answers 400 to a failed result that holds anything but text, also one of a saved session.
    #[test]
    fn a_failed_result_goes_without_its_pictures() {
        let (v, _) = super::convert(&crate::nested_image_result(), "model");
        let r = &v["content"][0];
        assert_eq!(r["is_error"], true);
        assert_eq!(r["content"], "before\nnested\nafter");
        let mut m = crate::nested_image_result();
        let nexo_core::Part::ToolResult { content, .. } = &mut m.content[0] else { panic!() };
        content.retain(|p| p.as_text().is_none());
        let nexo_core::Part::ToolResult { content, .. } = &mut content[0] else { panic!() };
        content.retain(|p| p.as_text().is_none());
        assert_eq!(super::convert(&m, "model").0["content"][0]["content"], "failed", "a picture was all it had");
    }
}

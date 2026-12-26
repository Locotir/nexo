//! The conversation: messages made of typed parts.
//!
//! Serialised, a [`Message`] is exactly the messages-API JSON the curator
//! understands: `{"role": "user", "content": [{"type": "text", "text": ...},
//! {"type": "tool_use", "id": ..., "name": ..., "input": {...}},
//! {"type": "tool_result", "tool_use_id": ..., "content": ...}, ...]}`.
//! A plain string `content` is accepted on input and read as one text part.

use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

mod parts;
#[cfg(test)]
mod tests;
mod tokens;
mod well_formed;

pub use parts::Parts;
pub use tokens::*;
pub use well_formed::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One block of a message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Part {
    Text {
        text: String,
    },
    /// The model's reasoning. `text` is what can be shown; `signature` and
    /// `encrypted` are opaque data some protocols require back verbatim on
    /// the next request (the adapter that produced them knows what to do).
    #[serde(rename = "thinking")]
    Reasoning {
        #[serde(rename = "thinking")]
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encrypted: Option<String>,
        /// The model that produced it; the opaque data is only valid for that model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// Reasoning the provider withheld; only its opaque data is kept.
    #[serde(rename = "redacted_thinking")]
    RedactedReasoning {
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    /// A call the model asked for. `id` ties the result to it.
    #[serde(rename = "tool_use")]
    ToolCall {
        id: String,
        name: String,
        #[serde(rename = "input", default = "empty_object")]
        args: Value,
    },
    /// What a tool answered, sent back in the next user message.
    ToolResult {
        #[serde(rename = "tool_use_id")]
        call_id: String,
        /// The tool's name (some protocols want it with the result).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, with = "string_or_parts")]
        content: Vec<Part>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
    Image {
        source: ImageSource,
    },
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    /// Replay and the curator clone messages. Share the large payload, keeping
    /// the decoded String's allocation and the same JSON string on the wire.
    Base64 {
        media_type: String,
        data: Arc<String>,
    },
    Url {
        url: String,
    },
}

impl Part {
    pub fn text(s: impl Into<String>) -> Part {
        Part::Text { text: s.into() }
    }

    pub fn tool_call(id: impl Into<String>, name: impl Into<String>, args: Value) -> Part {
        Part::ToolCall { id: id.into(), name: name.into(), args }
    }

    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>, is_error: bool) -> Part {
        Part::ToolResult { call_id: call_id.into(), name: None, content: vec![Part::text(content)], is_error }
    }

    /// The readable text of this part (reasoning included; tool calls and results give nothing).
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Part::Text { text } | Part::Reasoning { text, .. } => Some(text),
            _ => None,
        }
    }

    /// True for signed or opaque reasoning that another model than `model` produced.
    /// Parts without a recorded model (older sessions) are never foreign.
    pub fn is_foreign_reasoning(&self, model: &str) -> bool {
        match self {
            Part::Reasoning { model: Some(m), .. } | Part::RedactedReasoning { model: Some(m), .. } => m != model,
            _ => false,
        }
    }

    pub fn is_tool_call(&self) -> bool {
        matches!(self, Part::ToolCall { .. })
    }

    pub fn is_tool_result(&self) -> bool {
        matches!(self, Part::ToolResult { .. })
    }
}

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(with = "string_or_parts")]
    pub content: Parts,
}

impl Message {
    pub fn user(text: impl Into<String>) -> Message {
        Message::new(Role::User, vec![Part::text(text)])
    }

    pub fn assistant(text: impl Into<String>) -> Message {
        Message::new(Role::Assistant, vec![Part::text(text)])
    }

    pub fn new(role: Role, content: Vec<Part>) -> Message {
        Message { role, content: content.into() }
    }

    /// The message that carries the results of the calls in `calls`, in their order.
    pub fn tool_results(results: Vec<Part>) -> Message {
        debug_assert!(results.iter().all(Part::is_tool_result));
        Message::new(Role::User, results)
    }

    /// The visible text (text parts only, joined by blank lines).
    pub fn text(&self) -> String {
        let mut out = String::new();
        for p in &self.content {
            if let Part::Text { text } = p {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(text);
            }
        }
        out
    }

    /// The reasoning text, if any.
    pub fn reasoning(&self) -> String {
        self.content
            .iter()
            .filter_map(|p| match p {
                Part::Reasoning { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Whether the model reasoned, also where the provider keeps the text and sends only its signature or data.
    pub fn has_reasoning(&self) -> bool {
        self.content.iter().any(|p| match p {
            Part::Reasoning { text, signature, encrypted, .. } => {
                !text.trim().is_empty() || signature.is_some() || encrypted.is_some()
            }
            Part::RedactedReasoning { .. } => true,
            _ => false,
        })
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.content.iter().filter_map(|p| match p {
            Part::ToolCall { id, name, args } => Some((id.as_str(), name.as_str(), args)),
            _ => None,
        })
    }

    pub fn has_tool_calls(&self) -> bool {
        self.content.iter().any(Part::is_tool_call)
    }

    /// A tool reply, even when a request-only supervisor or goal note follows its results.
    pub fn is_tool_results(&self) -> bool {
        self.role == Role::User && self.content.iter().any(Part::is_tool_result)
    }

    /// Whether this is something the person said: a user message with text or a picture and no tool
    /// result. Standalone `[background jobs ended]` harness notices carry no words from the person
    /// (a person message that also carries ended jobs puts `PERSON_MARK` on its own line before their
    /// words) and must not start a new turn or strip earlier opaque reasoning.
    pub fn is_person(&self) -> bool {
        if self.role != Role::User || self.content.iter().any(Part::is_tool_result) {
            return false;
        }
        if self.content.iter().any(|p| matches!(p, Part::Image { .. })) {
            return true;
        }
        // The first text identifies the sender. A graph or task list appended to a job notice does not.
        self.content
            .iter()
            .find_map(|p| match p {
                Part::Text { text } => Some(!is_jobs_notice_only(text)),
                _ => None,
            })
            .unwrap_or(false)
    }
}

/// Whether a user-role text block is purely a harness-injected `[background jobs ended]` notice with
/// no person message following it.
fn is_jobs_notice_only(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("[background jobs ended]") && !trimmed.lines().any(|line| line == crate::agent::PERSON_MARK)
}

/// The index of the latest message the person wrote (see [`Message::is_person`]).
pub fn latest_person(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(Message::is_person)
}

/// The text of a tool result (its text parts joined).
pub fn result_text(content: &[Part]) -> String {
    content.iter().filter_map(Part::as_text).collect::<Vec<_>>().join("\n")
}

/// The text of a result for a call that has none recorded. A program killed after the call ran leaves the same
/// history as one killed before it, so this never says that the call did not run.
pub const NO_RESULT: &str =
    "No result of this call was saved. It may have run: check what it did before you run it again.";

/// `content` as a list of parts, or as a plain string meaning one text part.
mod string_or_parts {
    use super::*;

    pub fn serialize<S: Serializer>(parts: &[Part], s: S) -> Result<S::Ok, S::Error> {
        parts.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: From<Vec<Part>>>(d: D) -> Result<T, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Text(String),
            Parts(Vec<Part>),
        }
        Ok(match Either::deserialize(d)? {
            Either::Text(t) => vec![Part::text(t)],
            Either::Parts(p) => p,
        }
        .into())
    }
}

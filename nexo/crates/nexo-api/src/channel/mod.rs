//! Live channels: WebSocket connections and Server-Sent Events streams a site keeps open and pushes data through.
//! A HAR file holds their frames (`_webSocketMessages` in Chrome and Playwright) or their stream body
//! (`text/event-stream`); this module redacts them like any other body, sorts the messages into types (by a
//! discriminator field such as `type` or `event`, by the event name of a stream, else by the top-level shape), counts
//! each type with its direction and rate, tells heartbeats apart from data, and keeps the first client messages as
//! the subscribe example to replay. Pure: no network and no file. Only names, counts and shapes are kept.

use crate::auth::{self, Auth};
use crate::exchange::{fingerprint, opaque, scrub_json, secret_name, Exchange, Fp, SECRET};
use crate::shape::Shape;
use crate::template;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

mod analysis;
pub use analysis::*;

/// Object fields that may tell the kind of a message, in the order they are tried.
const FIELDS: [&str; 5] = ["type", "event", "op", "channel", "action"];
/// Values of a discriminator (or event names) that are heartbeats, lower case.
const BEAT_WORDS: [&str; 7] = ["ping", "pong", "heartbeat", "heart_beat", "keepalive", "keep-alive", "hb"];
/// A text frame this short and repeated is a heartbeat.
const TINY: usize = 8;
/// How many message types a channel keeps; the rest are counted as `(other)`.
const MAX_TYPES: usize = 30;
/// How many distinct values a discriminator may have.
const MAX_VALUES: usize = 20;
/// How many frames of one connection are read.
pub const MAX_FRAMES: usize = 5000;
/// How many bytes of one frame are read.
const MAX_FRAME: usize = 65536;
/// How many characters of a subscribe example are kept.
const MAX_EXAMPLE: usize = 300;
/// A channel seen for less than this many seconds gets no rate.
const MIN_SPAN: f64 = 5.0;

/// What kind of channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ws,
    Sse,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ws => "ws",
            Kind::Sse => "sse",
        }
    }

    pub fn of(name: &str) -> Option<Kind> {
        match name {
            "ws" => Some(Kind::Ws),
            "sse" => Some(Kind::Sse),
            _ => None,
        }
    }
}

/// One message of a channel, with its text already redacted.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    /// Sent by the client.
    pub send: bool,
    /// Seconds, on the clock of the capture, when it has one.
    pub time: Option<f64>,
    /// The WebSocket opcode: 1 text, 2 binary (its text is left empty), 9 ping, 10 pong. A stream comment line is 9.
    pub opcode: u8,
    pub text: String,
    /// The event name of a stream message (`message` when the stream gave none).
    pub event: Option<String>,
}

/// The messages one connection carried. `index` is the handshake in the list of exchanges.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub kind: Kind,
    pub index: usize,
    /// How many seconds the connection was observed, when the capture says.
    pub span: Option<f64>,
    pub msgs: Vec<Msg>,
}

/// One kind of message of a channel.
#[derive(Debug, Clone)]
pub struct MsgType {
    pub name: String,
    pub sent: usize,
    pub got: usize,
    /// Everything seen in the JSON messages of this type, merged; `seen == 0` when none was JSON.
    pub shape: Shape,
    /// The frames were binary.
    pub binary: bool,
}

impl MsgType {
    pub fn total(&self) -> usize {
        self.sent + self.got
    }

    /// `->` sent by the client, `<-` sent by the server, `<->` both.
    pub fn arrow(&self) -> &'static str {
        match (self.sent > 0, self.got > 0) {
            (true, true) => "<->",
            (true, false) => "->",
            _ => "<-",
        }
    }
}

/// The heartbeats of a channel: ping and pong frames, tiny repeated frames, stream comments, `{"type":"ping"}`.
#[derive(Debug, Clone, PartialEq)]
pub struct Beat {
    /// What they look like: `ping/pong`, `"2"`, `comment`.
    pub name: String,
    pub sent: usize,
    pub got: usize,
}

/// One live channel.
#[derive(Debug, Clone)]
pub struct Channel {
    /// A short name (`ws_socket`, `sse_events`).
    pub id: String,
    pub kind: Kind,
    /// `wss://host` or `https://host`.
    pub origin: String,
    /// `/socket/{id}`.
    pub path: String,
    /// How many connections the capture held.
    pub connections: usize,
    /// Indexes into [`crate::spec::Api::auth`] the handshake uses.
    pub auth: Vec<usize>,
    /// The field that tells the kind of a message, when most messages have one.
    pub field: Option<String>,
    /// Messages that are not heartbeats.
    pub messages: usize,
    /// Seconds the capture saw the channel open, when it can tell.
    pub span: Option<f64>,
    /// Busiest first.
    pub types: Vec<MsgType>,
    pub beat: Option<Beat>,
    /// The first client messages after the open, redacted: what to send to start the data.
    pub subscribe: Vec<String>,
}

impl Channel {
    /// Messages per minute for `n` messages, when the channel was seen long enough.
    pub fn per_min(&self, n: usize) -> Option<f64> {
        match self.span {
            Some(s) if s >= MIN_SPAN => Some(n as f64 / s * 60.0),
            _ => None,
        }
    }

    /// The type with this name.
    pub fn type_named(&self, name: &str) -> Option<&MsgType> {
        self.types.iter().find(|t| t.name == name)
    }
}

/// `12/min`, `3.5/min`, `0.4/min`.
pub fn rate_text(r: f64) -> String {
    if r >= 10.0 {
        format!("{:.0}/min", r)
    } else {
        format!("{:.1}/min", r)
    }
}

// ---------------------------------------------------------------- redaction

/// Replaces every secret in one frame: a JSON field with a secret name or a string equal to one (see
/// [`crate::exchange::scrub_json`]), a string whose fingerprint is in `known` (a secret the capture's headers, cookies
/// or bodies held), and in text that is not JSON every word that is a known secret or looks like a token, and the
/// value of a `name=value` word with a secret name.
pub fn redact_text(text: &str, known: &HashSet<Fp>) -> String {
    let mut end = text.len().min(MAX_FRAME);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    let t = text.trim();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(mut v) = serde_json::from_str::<Value>(t) {
            scrub_json(&mut v);
            scrub_known(&mut v, known);
            return v.to_string();
        }
    }
    let mut out = String::with_capacity(text.len());
    // the word after a secret's name (`token abc`, `Bearer abc`, `AUTH abc`) is the secret
    let mut after_name = false;
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let named = !word.contains('=') && secret_name(bare);
        if (word.len() >= 8 && (known.contains(&fingerprint(word)) || opaque(word))) || (after_name && !bare.is_empty())
        {
            out.push_str(SECRET);
        } else if let Some((k, v)) = word.split_once('=') {
            if secret_name(k) && !v.is_empty() {
                out.push_str(k);
                out.push('=');
                out.push_str(SECRET);
            } else {
                out.push_str(word);
            }
        } else {
            out.push_str(word);
        }
        after_name = named;
    }
    out
}

fn scrub_known(v: &mut Value, known: &HashSet<Fp>) {
    match v {
        Value::String(s) => {
            if s.len() >= 8 && known.contains(&fingerprint(s)) {
                *s = SECRET.to_string();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|x| scrub_known(x, known)),
        Value::Object(map) => map.iter_mut().for_each(|(_, x)| scrub_known(x, known)),
        _ => {}
    }
}

/// Strings that look like tokens become `<opaque>`, so an example never shows one.
fn hide_opaque(v: &mut Value) {
    match v {
        Value::String(s) => {
            if opaque(s) {
                *s = "<opaque>".to_string();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(hide_opaque),
        Value::Object(map) => map.iter_mut().for_each(|(_, x)| hide_opaque(x)),
        _ => {}
    }
}

// ---------------------------------------------------------------- server-sent events

/// Reads a stream a piece at a time: [`SseParser::feed`] returns the messages the piece completed.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: String,
    event: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn new() -> SseParser {
        SseParser::default()
    }

    fn line(&mut self, line: &str, out: &mut Vec<Msg>) {
        if line.is_empty() {
            if !self.data.is_empty() {
                let name = self.event.take().unwrap_or_else(|| "message".to_string());
                let name = if name.is_empty() { "message".to_string() } else { name };
                let text = std::mem::take(&mut self.data).join("\n");
                out.push(Msg { send: false, time: None, opcode: 1, text, event: Some(name) });
            } else {
                self.event = None;
            }
            return;
        }
        if let Some(c) = line.strip_prefix(':') {
            out.push(Msg {
                send: false,
                time: None,
                opcode: 9,
                text: c.trim().to_string(),
                event: Some("comment".to_string()),
            });
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.trim().to_string()),
            "data" => self.data.push(value.to_string()),
            _ => {}
        }
    }

    /// Adds a piece of the stream and returns the messages it completed.
    pub fn feed(&mut self, chunk: &str) -> Vec<Msg> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=i).collect();
            let line = line.trim_end_matches(['\n', '\r']).to_string();
            self.line(&line, &mut out);
            if out.len() >= MAX_FRAMES {
                self.buf.clear();
                break;
            }
        }
        out
    }

    /// The message a stream that ended without a blank line still holds.
    pub fn finish(&mut self) -> Vec<Msg> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            let rest = rest.trim_end_matches(['\n', '\r']).to_string();
            self.line(&rest, &mut out);
        }
        self.line("", &mut out);
        out
    }
}

/// The messages of a whole stream body.
pub fn parse_sse(text: &str) -> Vec<Msg> {
    let mut p = SseParser::new();
    let mut out = p.feed(text);
    out.extend(p.finish());
    out.truncate(MAX_FRAMES);
    out
}

#[cfg(test)]
pub(crate) mod tests;

//! The curator's copy of the history, without the data of its pictures.
//!
//! The curator reads the data of a picture once, for the hash of its message when it takes the message in; its estimate
//! counts every picture at the same size. From then on the value kept for it says only where the data is, and a view
//! gets it back from the messages, which share it with every other copy of the conversation.

use std::sync::Arc;

use nexo_core::message::{ImageSource, Message, Part};
use serde_json::{json, Value};

/// Calls `f` with the data of each inline picture in `v`, a message or a tool result, in order.
fn each_data(v: &mut Value, f: &mut impl FnMut(&mut Value)) {
    let Some(blocks) = v.get_mut("content").and_then(Value::as_array_mut) else { return };
    for b in blocks {
        if b["type"] != "image" {
            each_data(b, f);
        } else if let Some(data) = b.get_mut("source").and_then(|s| s.get_mut("data")) {
            f(data);
        }
    }
}

/// The data of each inline picture in `parts`, in the same order.
fn data_of<'a>(parts: &'a [Part], out: &mut Vec<&'a Arc<String>>) {
    for p in parts {
        match p {
            Part::Image { source: ImageSource::Base64 { data, .. } } => out.push(data),
            Part::ToolResult { content, .. } => data_of(content, out),
            _ => {}
        }
    }
}

fn each_data_mut(parts: &mut [Part], f: &mut impl FnMut(&mut Arc<String>)) {
    for p in parts {
        match p {
            Part::Image { source: ImageSource::Base64 { data, .. } } => f(data),
            Part::ToolResult { content, .. } => each_data_mut(content, f),
            _ => {}
        }
    }
}

/// Takes the data out of `v`, the value of message `at`. In its place goes `[at, picture]`, which is never mistaken for
/// data: that is always text.
pub(super) fn take_out(v: &mut Value, at: usize) {
    let mut n = 0;
    each_data(v, &mut |data| {
        *data = json!([at, n]);
        n += 1;
    });
}

/// Undoes [`take_out`]: `m` is the message `v` is the value of.
pub(super) fn put_back(v: &mut Value, m: &Message) {
    let mut held = Vec::new();
    data_of(&m.content, &mut held);
    let mut held = held.into_iter();
    each_data(v, &mut |data| {
        if let Some(d) = held.next() {
            *data = Value::String(d.to_string());
        }
    });
}

/// The data of the pictures of `messages`, which the curator was given whole.
pub(super) fn given(messages: &[Message]) -> Vec<Arc<String>> {
    let mut out = Vec::new();
    messages.iter().for_each(|m| data_of(&m.content, &mut out));
    out.into_iter().map(Arc::clone).collect()
}

/// The message `v` of a view, sharing the data of its pictures: with the message of `history` it was taken out of, or
/// with the one in `given` when the curator still had it.
pub(super) fn message(mut v: Value, history: &[Message], given: &[Arc<String>]) -> anyhow::Result<Message> {
    let (mut found, mut lost) = (Vec::new(), false);
    each_data(&mut v, &mut |data| {
        let shared = match &*data {
            Value::Array(place) => {
                let place = |i: usize| place.get(i).and_then(Value::as_u64).map(|n| n as usize);
                let mut held = Vec::new();
                if let Some(m) = place(0).and_then(|at| history.get(at)) {
                    data_of(&m.content, &mut held);
                }
                let shared = place(1).and_then(|n| held.get(n).map(|d| Arc::clone(d)));
                lost |= shared.is_none();
                shared
            }
            Value::String(s) => given.iter().find(|d| d.as_str() == s).map(Arc::clone),
            _ => None,
        };
        if shared.is_some() {
            *data = Value::String(String::new());
        }
        found.push(shared);
    });
    // never a request with an empty picture: the caller sends the history as it is
    anyhow::ensure!(!lost, "a picture of the view is not in the history");
    let mut m: Message = serde_json::from_value(v)?;
    if found.iter().any(Option::is_some) {
        let mut found = found.into_iter();
        each_data_mut(&mut m.content, &mut |data| {
            if let Some(Some(shared)) = found.next() {
                *data = shared;
            }
        });
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::message::Role;

    fn picture(data: &str) -> Part {
        Part::Image { source: ImageSource::Base64 { media_type: "image/png".into(), data: data.to_string().into() } }
    }

    fn with_pictures() -> Message {
        let nested = Part::ToolResult {
            call_id: "c1".into(),
            name: Some("read".into()),
            content: vec![Part::text("two shots"), picture("AAAA"), picture("BBBB")],
            is_error: false,
        };
        let link = Part::Image { source: ImageSource::Url { url: "https://example.invalid/p.png".into() } };
        Message::new(Role::User, vec![nested, Part::text("and"), link, picture("CCCC")])
    }

    #[test]
    fn the_data_goes_and_comes_back_as_it_was() {
        let history = vec![Message::user("look"), with_pictures()];
        let whole = serde_json::to_value(&history[1]).unwrap();
        let mut v = whole.clone();
        take_out(&mut v, 1);
        let light = v.to_string();
        assert!(!["AAAA", "BBBB", "CCCC"].iter().any(|d| light.contains(d)), "{light}");
        assert!(light.contains("https://example.invalid/p.png") && light.contains("two shots"));

        let back = message(v.clone(), &history, &[]).unwrap();
        assert_eq!(back, history[1]);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        data_of(&back.content, &mut a);
        data_of(&history[1].content, &mut b);
        assert_eq!(a.len(), 3);
        assert!(a.iter().zip(&b).all(|(a, b)| Arc::ptr_eq(a, b)), "shared, not copied");

        put_back(&mut v, &history[1]);
        assert_eq!(v, whole);
        let new = message(v.clone(), &history, &given(&history)).unwrap();
        assert_eq!(new, history[1]);
        let mut c = Vec::new();
        data_of(&new.content, &mut c);
        assert!(c.iter().zip(&b).all(|(c, b)| Arc::ptr_eq(c, b)), "shared with a message given whole too");
        assert_eq!(nexo_race::snapshot::message_hash(&v), nexo_race::snapshot::message_hash(&whole));
    }

    #[test]
    fn a_result_the_curator_cut_keeps_the_order_of_the_pictures_left() {
        let history = vec![with_pictures()];
        let mut v = serde_json::to_value(&history[0]).unwrap();
        take_out(&mut v, 0);
        v["content"][0]["content"] = json!("[curator] left out");
        let m = message(v, &history, &[]).unwrap();
        assert_eq!(m.content.last(), Some(&picture("CCCC")));
    }

    #[test]
    fn a_picture_that_is_nowhere_is_an_error_and_not_an_empty_picture() {
        let mut v = serde_json::to_value(with_pictures()).unwrap();
        take_out(&mut v, 7);
        assert!(message(v, &[with_pictures()], &[]).is_err());
    }
}

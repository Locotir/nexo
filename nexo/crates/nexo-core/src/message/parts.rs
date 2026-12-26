//! The parts of a message, held once however many copies of the message there are.

use std::ops::{Deref, DerefMut};

use super::*;

/// The parts of a message. The saved session, the history the loop keeps, the curator's record of what it saw, the
/// last request and the snapshot each sub-agent reads all hold the same messages: a copy of one shares its parts, and
/// changing a copy (through `DerefMut`) first takes the parts for itself, so no other copy sees the change.
#[derive(Clone, Default)]
pub struct Parts(Arc<Vec<Part>>);

impl Deref for Parts {
    type Target = Vec<Part>;
    fn deref(&self) -> &Vec<Part> {
        &self.0
    }
}

impl DerefMut for Parts {
    fn deref_mut(&mut self) -> &mut Vec<Part> {
        Arc::make_mut(&mut self.0)
    }
}

impl From<Vec<Part>> for Parts {
    fn from(parts: Vec<Part>) -> Parts {
        Parts(Arc::new(parts))
    }
}

/// Two copies that still share their parts are equal without reading them.
impl PartialEq for Parts {
    fn eq(&self, other: &Parts) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl PartialEq<Vec<Part>> for Parts {
    fn eq(&self, other: &Vec<Part>) -> bool {
        *self.0 == *other
    }
}

impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl IntoIterator for Parts {
    type Item = Part;
    type IntoIter = std::vec::IntoIter<Part>;
    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).into_iter()
    }
}

impl<'a> IntoIterator for &'a Parts {
    type Item = &'a Part;
    type IntoIter = std::slice::Iter<'a, Part>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a mut Parts {
    type Item = &'a mut Part;
    type IntoIter = std::slice::IterMut<'a, Part>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_share_their_parts_until_one_of_them_changes() {
        let first = Message::user("the words");
        let mut second = first.clone();
        assert!(Arc::ptr_eq(&first.content.0, &second.content.0));
        second.content.push(Part::text("a note"));
        assert_eq!(first.content, vec![Part::text("the words")]);
        assert_eq!(second.content.len(), 2);
        assert_ne!(first, second);
        second.content.pop();
        assert_eq!(first, second, "equal by what they hold, not by who holds it");
    }

    #[test]
    fn a_shared_message_reads_and_writes_the_same_json() {
        let m = Message::new(Role::User, vec![Part::text("a"), Part::tool_result("c", "out", true)]);
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(
            json,
            r#"{"role":"user","content":[{"type":"text","text":"a"},{"type":"tool_result","tool_use_id":"c","content":[{"type":"text","text":"out"}],"is_error":true}]}"#
        );
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), m);
        assert_eq!(serde_json::from_str::<Message>(r#"{"role":"user","content":"a"}"#).unwrap(), Message::user("a"));
        assert_eq!(format!("{:?}", Message::user("a")), r#"Message { role: User, content: [Text { text: "a" }] }"#);
    }
}

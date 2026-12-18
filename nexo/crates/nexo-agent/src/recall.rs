//! The answer to a `recall` call: a message the context left out, back as it was, from the whole
//! history the session keeps (the tool is `nexo_tools::recall`; the curator names messages `m#####`).
//!
//! A name may start with a lane and a colon. `p:m00042` is a sub-agent's name for a message of the conversation
//! that sent it, as that stood then. `a3:m00002` is a message of sub-agent lane `a3`
//! ([`crate::session::lane`]), for the agent that started that sub-agent.

use std::path::Path;

use nexo_core::message::{Message, Part};
use nexo_core::{ResultRoom, ToolOutput};
use serde_json::Value;

/// Characters one answer carries at most; a longer message comes back in parts (`from`, `to`, and `skip` within one long line).
pub const MAX_CHARS: usize = 60_000;

/// A message longer than this many characters comes back as its head and tail when `recall` names no `from`, `to` or
/// `skip`. About 4k tokens: in the measured sessions the recalls of 12k-character outputs were glances at one figure
/// or name (a build, a listing), while the 40k-60k ones were comparisons that went on with a range anyway.
pub const DIGEST_ABOVE: usize = 16_000;
/// Characters of the head and of the tail a digest carries (about 3k tokens together).
const DIGEST_HEAD: usize = 8_000;
const DIGEST_TAIL: usize = 4_000;

/// The place in the conversation (from 0) that a name like `m00042`, `m42` or `42` gives.
pub fn index_of(name: &str) -> Option<usize> {
    let n = name.trim().trim_start_matches(['m', 'M', '#']);
    n.parse::<usize>().ok().filter(|&k| k > 0).map(|k| k - 1)
}

/// What a sub-agent calls the conversation that sent it, before the colon of a name.
pub const PARENT: &str = "p";

/// The lane a name asks in and the message name after it: `a3:m00002` is (`a3`, `m00002`). None for a name with
/// no lane before it.
pub fn lane_of(name: &str) -> Option<(&str, &str)> {
    let (lane, rest) = name.trim().split_once(':')?;
    let lane = lane.trim();
    let named = !lane.is_empty() && lane.bytes().all(|b| b.is_ascii_alphanumeric()) && index_of(lane).is_none();
    named.then_some((lane, rest))
}

/// The text of a message as it was: its text, the calls it made and the outputs it carried.
pub fn message_text(m: &Message) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in &m.content {
        match p {
            Part::Text { text } => out.push(text.clone()),
            Part::ToolCall { id, name, args } => out.push(format!("[call {name}, id={id}] {args}")),
            Part::ToolResult { call_id, name, content, is_error } => {
                let body: Vec<String> = content
                    .iter()
                    .filter_map(|c| match c {
                        Part::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                let what = name.as_deref().unwrap_or("tool");
                let err = if *is_error { " (error)" } else { "" };
                out.push(format!("[output of {what}{err}, call_id={call_id}]\n{}", body.join("\n")));
            }
            _ => {}
        }
    }
    out.join("\n")
}

/// What `recall` names a message by and the text it numbers. A message that only carries one output
/// numbers the output alone, so line k is line k of what the tool printed, as the curator's marks count it.
fn numbered(m: &Message) -> (String, String) {
    if let [Part::ToolResult { call_id, name, content, is_error }] = m.content.as_slice() {
        let body: Vec<&str> = content
            .iter()
            .filter_map(|c| match c {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let err = if *is_error { ", an error" } else { "" };
        return (
            format!(" (the output of {}{err}, call_id={call_id})", name.as_deref().unwrap_or("a tool")),
            body.join("\n"),
        );
    }
    (String::new(), message_text(m))
}

/// For a message that only makes calls: where their outputs are (the next message carries them).
fn outputs_at(lane: &str, history: &[Message], i: usize) -> Option<String> {
    let calls = history[i].content.iter().all(|p| matches!(p, Part::ToolCall { .. }));
    let next = history.get(i + 1)?;
    (calls && next.content.iter().any(|p| matches!(p, Part::ToolResult { .. })))
        .then(|| format!("\n(its output is {lane}m{:05}: recall that for what it printed)", i + 2))
}

struct Digest {
    text: String,
    head_n: usize,
    /// The line (from 1) the tail starts at.
    tail_from: usize,
    omitted_chars: usize,
}

/// The first and last lines of a long output within [`DIGEST_HEAD`] and [`DIGEST_TAIL`] characters (less when `max` is
/// smaller). `None` when the first line alone is longer than the head or when nothing would be left out, so the
/// ordinary answer (whole, or in parts) applies.
fn digest(lines: &[&str], max: usize) -> Option<Digest> {
    let head_room = DIGEST_HEAD.min(max / 3 * 2);
    let tail_room = DIGEST_TAIL.min(max / 3);
    let mut head_n = 0;
    let mut used = 0;
    for l in lines {
        if used + l.len() + 1 > head_room {
            break;
        }
        used += l.len() + 1;
        head_n += 1;
    }
    let mut tail_n = 0;
    let mut used_tail = 0;
    for l in lines.iter().rev() {
        if used_tail + l.len() + 1 > tail_room || head_n + tail_n + 1 >= lines.len() {
            break;
        }
        used_tail += l.len() + 1;
        tail_n += 1;
    }
    if head_n == 0 || head_n + tail_n >= lines.len() {
        return None;
    }
    let tail_from = lines.len() - tail_n + 1;
    let omitted_chars = lines[head_n..tail_from - 1].iter().map(|l| l.len() + 1).sum();
    let mut text = lines[..head_n].join("\n");
    text.push_str(&format!("\n[... lines {}-{} left out ...]", head_n + 1, tail_from - 1));
    if tail_n > 0 {
        text.push('\n');
        text.push_str(&lines[tail_from - 1..].join("\n"));
    }
    Some(Digest { text, head_n, tail_from, omitted_chars })
}

/// The answer to a `recall` call over the whole `history`.
pub fn answer(history: &[Message], args: &Value) -> ToolOutput {
    answer_within(history, args, None)
}

/// [`answer`] held to the room one result may take of the model's window, when it is smaller than [`MAX_CHARS`]: a part
/// that is cut to it says so, besides where the rest is.
pub fn answer_within(history: &[Message], args: &Value, room: Option<ResultRoom>) -> ToolOutput {
    own(history, args, room, "m00042")
}

/// [`answer`] for a sub-agent that may also read the conversation that sent it: what is no name is answered
/// with both forms.
pub fn answer_sub(history: &[Message], args: &Value) -> ToolOutput {
    own(history, args, None, "m00042 or p:m00042")
}

/// The name a call asks for.
fn asked(args: &Value) -> Option<&str> {
    args.get("message").and_then(Value::as_str)
}

/// The answer to a call that names no message.
fn unnamed() -> ToolOutput {
    ToolOutput::error("`message` is required: the name the message was left out under, like m00042")
}

fn own(history: &[Message], args: &Value, room: Option<ResultRoom>, forms: &str) -> ToolOutput {
    let Some(name) = asked(args) else { return unnamed() };
    let Some(i) = index_of(name) else {
        return ToolOutput::error(format!("`{name}` is not a message name: use the form {forms}"));
    };
    if i >= history.len() {
        return ToolOutput::error(format!("there is no message {name}: the conversation has {}", history.len()));
    }
    part("", history, i, args, room)
}

/// The answer to a sub-agent's `recall` of the conversation that sent it (`p:m00042`). `parent` is that
/// conversation as it stood when the sub-agent started, so a message said since has no name here; none when the
/// sub-agent was given no conversation (a clean start, or an agent with no session behind it).
pub fn answer_parent(parent: Option<&[Message]>, args: &Value) -> ToolOutput {
    let Some(name) = asked(args) else { return unnamed() };
    let Some(parent) = parent else {
        return ToolOutput::error(format!("`{name}`: you were not given the conversation that sent you"));
    };
    let Some(i) = index_of(lane_of(name).map_or(name, |(_, rest)| rest)) else {
        return ToolOutput::error(format!("`{name}` is not a message name: use the form p:m00042"));
    };
    if i >= parent.len() {
        return ToolOutput::error(format!(
            "there is no message {name} for you: the conversation that sent you is yours to read as it stood \
             then, up to p:m{:05}",
            parent.len()
        ));
    }
    part("p:", parent, i, args, None)
}

/// The answer to a `recall` that names a sub-agent's lane (`a3:m00002`), from that lane's file beside the session
/// at `session` as it stands now: the lane of a sub-agent still at work answers with what it has written so far.
/// `by` is the lane of the sub-agent that asks, which reads the lanes of the sub-agents it started itself and no
/// other; none for the session's own agent, which reads any of them.
pub fn answer_lane(session: &Path, by: Option<&str>, args: &Value, room: Option<ResultRoom>) -> ToolOutput {
    let Some(name) = asked(args) else { return unnamed() };
    let Some((lane, rest)) = lane_of(name) else {
        return ToolOutput::error(format!("`{name}` is not a message name: use the form a3:m00042"));
    };
    let lane = lane.to_ascii_lowercase();
    let not_yours = || {
        ToolOutput::error(format!(
            "`{name}`: lane {lane} is not one you started. You read your own messages (m00042), the conversation \
             that sent you (p:m00042) and the lanes of sub-agents you started yourself"
        ))
    };
    if lane == PARENT {
        // only a sub-agent has a conversation that sent it
        return ToolOutput::error(format!(
            "`{name}` is a sub-agent's name for a message of this conversation: here it is {}",
            rest.trim()
        ));
    }
    if session.file_name().is_none() {
        return if by.is_some() {
            not_yours()
        } else {
            ToolOutput::error(format!("there is no lane {lane}: this session is saved nowhere, so it keeps none"))
        };
    }
    let read = match crate::session::lane::read(session, &lane) {
        Ok(read) => match (by, &read.head) {
            (None, _) => read,
            (Some(_), Some(head)) if head.by.as_deref() == by => read,
            // its run has written nothing yet, not even who started it: there is nothing to read or to keep back
            (Some(_), None) => Default::default(),
            // to a sub-agent, a lane it did not start is as one that is not there
            _ => return not_yours(),
        },
        Err(_) if by.is_some() => return not_yours(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return ToolOutput::error(match crate::session::lane::ids(session).as_slice() {
                [] => format!("there is no lane {lane}: this session has no sub-agent lanes"),
                [only] => format!("there is no lane {lane}: this session's only lane is {only}"),
                [first, .., last] => format!("there is no lane {lane}: this session's lanes are {first} to {last}"),
            })
        }
        Err(e) => return ToolOutput::error(format!("lane {lane} cannot be read: {e}")),
    };
    let Some(i) = index_of(rest) else {
        return ToolOutput::error(format!("`{name}` is not a message name: use the form {lane}:m00042"));
    };
    if i >= read.messages.len() {
        // a lane with no closing line may still be written
        let so_far = if read.closed.is_none() { " so far" } else { "" };
        return ToolOutput::error(format!(
            "there is no message {name}: lane {lane} has {}{so_far}",
            read.messages.len()
        ));
    }
    part(&format!("{lane}:"), &read.messages, i, args, room)
}

/// Message `i` of `history`, whole or the part of it `args` asks for. `lane` is what its name starts with (`p:`,
/// `a3:`; nothing for the conversation's own), so that the names the answer gives are the ones to ask for next.
fn part(lane: &str, history: &[Message], i: usize, args: &Value, room: Option<ResultRoom>) -> ToolOutput {
    let max = room.map_or(MAX_CHARS, |r| r.cap(MAX_CHARS));
    let window =
        room.filter(|_| max < MAX_CHARS).map(|r| format!("; cut to {max} characters for a {}-token window", r.window));
    let window = window.unwrap_or_default();
    let id = format!("{lane}m{:05}", i + 1);
    let (what, text) = numbered(&history[i]);
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len().max(1);
    let line = |k: &str| args.get(k).and_then(Value::as_u64).map(|v| v as usize);
    let from = line("from").unwrap_or(1).clamp(1, total);
    let to = line("to").unwrap_or(total).clamp(from, total);
    let skip = line("skip").unwrap_or(0);
    let first = lines.get(from - 1).copied().unwrap_or("");
    // a line longer than one answer holds (a minified file, a dump) comes back in parts of its own
    // characters: `skip` says how many of the line's characters were already brought back
    if skip > 0 || first.len() + 1 > max {
        let len = first.chars().count();
        let skip = skip.min(len);
        let mut end = skip;
        let mut bytes = 0;
        for c in first.chars().skip(skip) {
            bytes += c.len_utf8();
            if bytes > max {
                break;
            }
            end += 1;
        }
        let piece: String = first.chars().skip(skip).take(end - skip).collect();
        let more = if end < len {
            format!(" (the rest of this line: recall with from={from}, skip={end}{window})")
        } else if from < to {
            format!(" (the next line: recall with from={})", from + 1)
        } else {
            String::new()
        };
        let head = format!("{id}{what}, line {from} of {total}, characters {skip}-{end} of {len}{more}:");
        let tail =
            if end >= len && from >= total { outputs_at(lane, history, i).unwrap_or_default() } else { String::new() };
        return ToolOutput::ok(format!("{head}\n{piece}{tail}"));
    }
    let whole = args.get("from").is_none() && args.get("to").is_none() && args.get("skip").is_none();
    if whole && text.len() > DIGEST_ABOVE.min(max) {
        if let Some(d) = digest(&lines, max) {
            let head = format!(
                "{id}{what}, lines 1-{} and {}-{total} of {total}; lines {}-{} ({} characters) left out, recall with from={}, to={} for them{window}:",
                d.head_n,
                d.tail_from,
                d.head_n + 1,
                d.tail_from - 1,
                d.omitted_chars,
                d.head_n + 1,
                d.tail_from - 1
            );
            let tail = outputs_at(lane, history, i).unwrap_or_default();
            return ToolOutput::ok(format!("{head}\n{}{tail}", d.text));
        }
    }
    let mut body = String::new();
    let mut last = from - 1;
    for l in lines.iter().take(to).skip(from - 1) {
        if body.len() + l.len() + 1 > max && last >= from {
            break;
        }
        body.push_str(l);
        body.push('\n');
        last += 1;
    }
    let head = if from == 1 && last == total {
        format!("{id}{what}, as it was:")
    } else if last < to {
        format!("{id}{what}, lines {from}-{last} of {total} (the rest: recall with from={}{window}):", last + 1)
    } else {
        format!("{id}{what}, lines {from}-{last} of {total}:")
    };
    let tail = outputs_at(lane, history, i).unwrap_or_default();
    ToolOutput::ok(format!("{head}\n{}{tail}", body.trim_end_matches('\n')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn history() -> Vec<Message> {
        let out: String = (1..=5).map(|k| format!("row {k}\n")).collect();
        vec![
            Message::user("Count the rows."),
            Message::new(
                nexo_core::message::Role::Assistant,
                vec![Part::ToolCall { id: "c1".into(), name: "bash".into(), args: json!({"command": "cat t"}) }],
            ),
            Message::tool_results(vec![Part::ToolResult {
                call_id: "c1".into(),
                name: Some("bash".into()),
                content: vec![Part::text(out)],
                is_error: false,
            }]),
        ]
    }

    fn long_history(rows: usize, width: usize) -> Vec<Message> {
        let out: String = (1..=rows).map(|k| format!("{k:05} {}\n", "x".repeat(width))).collect();
        let mut h = history();
        h[2] = Message::tool_results(vec![Part::ToolResult {
            call_id: "c1".into(),
            name: Some("bash".into()),
            content: vec![Part::text(out)],
            is_error: false,
        }]);
        h
    }

    #[test]
    fn a_long_output_without_a_range_comes_back_as_head_and_tail() {
        let h = long_history(2_000, 50);
        let o = answer(&h, &json!({"message": "m00003"}));
        assert!(!o.is_error, "{}", o.content);
        assert!(o.content.len() < 14_000, "{}", o.content.len());
        assert!(o.content.contains("left out, recall with from="), "{}", &o.content[..300]);
        assert!(o.content.contains("00001 xxx") && o.content.contains("02000 xxx"));
        assert!(!o.content.contains("01000 xxx"));
        // the range it names gives the middle
        let mid = answer(&h, &json!({"message": "m00003", "from": 1000, "to": 1001}));
        assert!(mid.content.contains("01000 xxx"));
    }

    #[test]
    fn the_digest_starts_just_above_its_threshold_and_a_range_or_skip_turns_it_off() {
        // rows of 9 characters ("NNNNN " + "xxx" + newline = 10 bytes): 1_600 rows is exactly the threshold
        let at = long_history(1_600, 3);
        let o = answer(&at, &json!({"message": "m00003"}));
        assert!(o.content.contains(", as it was:"), "{}", &o.content[..200]);
        let over = long_history(1_601, 3);
        let o = answer(&over, &json!({"message": "m00003"}));
        assert!(o.content.contains("left out"), "{}", &o.content[..200]);
        let o = answer(&over, &json!({"message": "m00003", "from": 1}));
        assert!(!o.content.contains("left out"));
        let o = answer(&over, &json!({"message": "m00003", "skip": 1}));
        assert!(!o.content.contains("left out"));
    }

    #[test]
    fn short_empty_and_single_line_outputs_are_not_digested() {
        let o = answer(&long_history(0, 0), &json!({"message": "m00003"}));
        assert!(!o.is_error && !o.content.contains("left out"), "{}", o.content);
        // one line longer than the threshold: the ordinary answer
        let o = answer(&long_history(1, 20_000), &json!({"message": "m00003"}));
        assert!(!o.content.contains("left out"), "{}", &o.content[..200]);
    }

    #[test]
    fn the_digest_does_not_split_a_multibyte_character() {
        let h = long_history(1_500, 40);
        let mut h2 = h.clone();
        h2[2] = Message::tool_results(vec![Part::ToolResult {
            call_id: "c1".into(),
            name: Some("bash".into()),
            content: vec![Part::text((0..1_500).map(|k| format!("{k} {}\n", "é".repeat(40))).collect::<String>())],
            is_error: false,
        }]);
        let o = answer(&h2, &json!({"message": "m00003"}));
        assert!(o.content.contains("left out"));
        assert!(o.content.contains("ééé"));
    }

    #[test]
    fn a_message_comes_back_exactly() {
        let o = answer(&history(), &json!({"message": "m00003"}));
        assert!(!o.is_error, "{}", o.content);
        assert!(o.content.starts_with("m00003 (the output of bash, call_id=c1), as it was:\nrow 1\n"), "{}", o.content);
        assert!(o.content.ends_with("row 5"), "{}", o.content);
        assert_eq!(index_of("m3"), Some(2));
        assert_eq!(index_of("3"), Some(2));
        assert_eq!(index_of("m0"), None);
    }

    #[test]
    fn part_of_a_message_and_bad_names() {
        let o = answer(&history(), &json!({"message": "m00003", "from": 3, "to": 4}));
        assert_eq!(o.content, "m00003 (the output of bash, call_id=c1), lines 3-4 of 5:\nrow 3\nrow 4");
        let o = answer(&history(), &json!({"message": "m00002"}));
        assert_eq!(o.content, "m00002, as it was:\n[call bash, id=c1] {\"command\":\"cat t\"}\n(its output is m00003: recall that for what it printed)");
        assert!(answer(&history(), &json!({"message": "m00009"})).is_error);
        assert!(answer(&history(), &json!({"message": "x"})).is_error);
        assert!(answer(&history(), &json!({})).is_error);
    }

    #[test]
    fn parallel_calls_and_results_keep_their_ids() {
        let history = vec![
            Message::new(
                nexo_core::message::Role::Assistant,
                vec![
                    Part::ToolCall { id: "a".into(), name: "read".into(), args: json!({"path":"old"}) },
                    Part::ToolCall { id: "b".into(), name: "read".into(), args: json!({"path":"new"}) },
                ],
            ),
            Message::tool_results(vec![
                Part::ToolResult {
                    call_id: "b".into(),
                    name: Some("read".into()),
                    content: vec![Part::text("30 days")],
                    is_error: false,
                },
                Part::ToolResult {
                    call_id: "a".into(),
                    name: Some("read".into()),
                    content: vec![Part::text("60 days")],
                    is_error: false,
                },
            ]),
        ];
        let calls = answer(&history, &json!({"message":"m1"})).content;
        let results = answer(&history, &json!({"message":"m2"})).content;
        assert!(calls.contains("[call read, id=a] {\"path\":\"old\"}"));
        assert!(calls.contains("[call read, id=b] {\"path\":\"new\"}"));
        assert!(results.contains("[output of read, call_id=b]\n30 days"));
        assert!(results.contains("[output of read, call_id=a]\n60 days"));
    }

    #[test]
    fn one_huge_line_comes_back_in_parts_the_header_says_how_to_follow() {
        let line = "é".repeat(200_000);
        let h = vec![Message::user(line.clone()), Message::assistant("ok")];
        let o = answer(&h, &json!({"message": "m00001"}));
        assert!(!o.is_error);
        let (head, body) = o.content.split_once(":\n").unwrap();
        assert!(body.len() <= MAX_CHARS && body.chars().all(|c| c == 'é'), "{}", body.len());
        let end = body.chars().count();
        assert_eq!(
            head,
            format!(
                "m00001, line 1 of 1, characters 0-{end} of 200000 (the rest of this line: recall with from=1, skip={end})"
            )
        );
        // following the header until the end gives the whole line back
        let mut got = body.to_string();
        let mut skip = end;
        while got.chars().count() < 200_000 {
            let o = answer(&h, &json!({"message": "m00001", "from": 1, "skip": skip}));
            let (head, body) = o.content.split_once(":\n").unwrap();
            assert!(head.contains(&format!("characters {skip}-")), "{head}");
            skip += body.chars().count();
            got.push_str(body);
        }
        assert_eq!(got, line);
    }

    #[test]
    fn a_name_may_start_with_a_lane() {
        assert_eq!(lane_of("a3:m00002"), Some(("a3", "m00002")));
        assert_eq!(lane_of(" p:m42 "), Some(("p", "m42")));
        // a message name is no lane, nor is anything that could be a path
        for plain in ["m00042", "m00042:10", "3:m1", ":m1", "../a1:m1", "a 1:m1"] {
            assert_eq!(lane_of(plain), None, "{plain}");
        }
        // so what was no name before is answered as it was
        let o = answer(&history(), &json!({"message": "m00003:2"}));
        assert_eq!(o.content, "`m00003:2` is not a message name: use the form m00042");
    }

    #[test]
    fn a_sub_agent_reads_the_conversation_that_sent_it_up_to_where_it_stood() {
        let h = history();
        // it started when the conversation had two messages
        let then = Some(&h[..2]);
        let o = answer_parent(then, &json!({"message": "p:m00001"}));
        assert_eq!((o.content.as_str(), o.is_error), ("p:m00001, as it was:\nCount the rows.", false));
        // the call is there; its output came later and is not named
        let o = answer_parent(then, &json!({"message": "p:m2"}));
        assert_eq!(o.content, "p:m00002, as it was:\n[call bash, id=c1] {\"command\":\"cat t\"}");
        let o = answer_parent(then, &json!({"message": "p:m00003"}));
        assert!(o.is_error);
        assert_eq!(
            o.content,
            "there is no message p:m00003 for you: the conversation that sent you is yours to read as it stood then, \
             up to p:m00002"
        );
        // the names an answer gives are the ones to ask for next
        let o = answer_parent(Some(&h), &json!({"message": "p:m00002"}));
        assert!(o.content.ends_with("\n(its output is p:m00003: recall that for what it printed)"), "{}", o.content);
        let o = answer_parent(Some(&h), &json!({"message": "p:m00003", "from": 2, "to": 3}));
        assert_eq!(o.content, "p:m00003 (the output of bash, call_id=c1), lines 2-3 of 5:\nrow 2\nrow 3");
        // none was given: a clean start, or no session behind the agent
        let o = answer_parent(None, &json!({"message": "p:m00001"}));
        assert_eq!(o.content, "`p:m00001`: you were not given the conversation that sent you");
        assert!(answer_parent(then, &json!({"message": "p:x"})).content.ends_with("use the form p:m00042"));
        // its own messages keep their plain names, and what is no name is answered with both forms
        let own = json!({"message": "m00003"});
        assert_eq!(answer_sub(&h, &own).content, answer(&h, &own).content);
        assert_eq!(
            answer_sub(&h, &json!({"message": "x"})).content,
            "`x` is not a message name: use the form m00042 or p:m00042"
        );
    }

    /// A lane beside `session`, started by the sub-agent of lane `by` (none: by the session's own agent), with
    /// nothing written yet.
    fn bare_lane(session: &Path, by: Option<&str>) -> crate::session::lane::Lane {
        let head = crate::session::lane::LaneHead {
            id: String::new(),
            parent: "s1".into(),
            parent_path: session.to_path_buf(),
            seq_ceiling: 0,
            by: by.map(str::to_string),
            run: "c#1".into(),
            profile: "general".into(),
            provider: String::new(),
            model: String::new(),
            spawned: String::new(),
        };
        crate::session::lane::Lane::start(session, head).unwrap()
    }

    /// [`bare_lane`] holding the messages of [`history`].
    fn lane(session: &Path, by: Option<&str>) -> crate::session::lane::Lane {
        let lane = bare_lane(session, by);
        lane.record(&history());
        lane
    }

    #[test]
    fn the_agent_that_started_a_sub_agent_reads_its_lane_by_name() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s1.jsonl");
        let ask = |name: &str| answer_lane(&session, None, &json!({ "message": name }), None);
        assert_eq!(ask("a1:m00001").content, "there is no lane a1: this session has no sub-agent lanes");
        let a1 = lane(&session, None);
        // a lane still written answers with what it holds
        assert_eq!(ask("a1:m00001").content, "a1:m00001, as it was:\nCount the rows.");
        assert!(ask("a1:m2").content.ends_with("\n(its output is a1:m00003: recall that for what it printed)"));
        let part = answer_lane(&session, None, &json!({"message": "A1:m00003", "from": 5}), None);
        assert_eq!(part.content, "a1:m00003 (the output of bash, call_id=c1), lines 5-5 of 5:\nrow 5");
        assert_eq!(ask("a1:m00004").content, "there is no message a1:m00004: lane a1 has 3 so far");
        a1.close(crate::session::lane::LaneEnd::Ok);
        assert_eq!(ask("a1:m00004").content, "there is no message a1:m00004: lane a1 has 3");
        // lanes there are not, and names that are none
        assert_eq!(ask("a2:m00001").content, "there is no lane a2: this session's only lane is a1");
        lane(&session, None);
        assert_eq!(ask("a7:m00001").content, "there is no lane a7: this session's lanes are a1 to a2");
        assert_eq!(ask("../a1:m00001").content, "`../a1:m00001` is not a message name: use the form a3:m00042");
        assert_eq!(ask("a1:x").content, "`a1:x` is not a message name: use the form a1:m00042");
        // `p:` is a sub-agent's name for this conversation
        let o = ask("p:m00002");
        assert!(o.is_error && o.content.ends_with("here it is m00002"), "{}", o.content);
        // a session saved nowhere keeps no lane
        let o = answer_lane(Path::new(""), None, &json!({"message": "a1:m00001"}), None);
        assert_eq!(o.content, "there is no lane a1: this session is saved nowhere, so it keeps none");
    }

    #[test]
    fn a_sub_agent_reads_the_lanes_it_started_and_no_other() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s1.jsonl");
        // a1 is a lead, a2 a worker it started, a3 another sub-agent of the session's own agent
        for by in [None, Some("a1"), None] {
            lane(&session, by);
        }
        let ask = |by: &str, name: &str| answer_lane(&session, Some(by), &json!({ "message": name }), None);
        assert_eq!(ask("a1", "a2:m00001").content, "a2:m00001, as it was:\nCount the rows.");
        // a sibling's, the one that started it, one that is not there: the same answer, with nothing of theirs in it
        let refused = ask("a3", "a1:m00001").content;
        assert!(refused.starts_with("`a1:m00001`: lane a1 is not one you started."), "{refused}");
        for (by, name) in [("a1", "a3:m00001"), ("a2", "a1:m00001"), ("a3", "a2:m00001"), ("a1", "a9:m00001")] {
            let o = ask(by, name);
            assert!(o.is_error && o.content.contains("is not one you started"), "{by} {name}: {}", o.content);
            assert!(!o.content.contains("Count the rows") && !o.content.contains("lanes are"), "{}", o.content);
        }
        let o = answer_lane(Path::new(""), Some("a1"), &json!({"message": "a2:m00001"}), None);
        assert!(o.is_error && o.content.contains("is not one you started"), "{}", o.content);
        // a run that has written nothing yet, not even its first line, has nothing to read whoever asks
        let _starting = bare_lane(&session, Some("a1"));
        for by in ["a1", "a3"] {
            assert_eq!(ask(by, "a4:m00001").content, "there is no message a4:m00001: lane a4 has 0 so far");
        }
    }
}

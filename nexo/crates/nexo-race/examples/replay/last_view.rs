//! The last view, message by message: which go as they are, which the curator rebuilt, and the anchor.

use super::*;

pub(super) fn print_last_view(last_msgs: &[Value], last_view: &[Value]) {
    let raw_index: HashMap<String, usize> = last_msgs.iter().enumerate().map(|(i, m)| (m.to_string(), i)).collect();
    let mut plain = 0;
    let mut rebuilt = Vec::new();
    for (j, v) in last_view.iter().enumerate() {
        if raw_index.contains_key(&v.to_string()) {
            plain += 1;
        } else {
            rebuilt.push((j, v));
        }
    }
    println!();
    println!(
        "last view: {} of {} messages sent as they are, {} rebuilt by the curator",
        plain,
        last_msgs.len(),
        rebuilt.len()
    );
    for (j, v) in &rebuilt {
        let t = text_of(v);
        let role = v["role"].as_str().unwrap_or("?");
        let one_line: String = t.chars().take(110).map(|c| if c == '\n' { ' ' } else { c }).collect();
        println!("  view[{j}] {role} {}tok: {one_line}", tokens_of(v));
    }
    if let Some(anchor) = last_view.first().filter(|v| !raw_index.contains_key(&v.to_string())) {
        println!();
        println!("===== anchor (the first message of the last view, rebuilt by the curator) =====");
        println!("{}", text_of(anchor));
    } else if let Some(first) = last_view.first() {
        // the anchor is folded into the first message: print the part that is not the original text
        let orig = last_msgs.first().map(text_of).unwrap_or_default();
        let now = text_of(first);
        if now.len() > orig.len() {
            println!();
            println!("===== added to the first message by the curator =====");
            println!("{}", &now[orig.len()..]);
        }
    }
}

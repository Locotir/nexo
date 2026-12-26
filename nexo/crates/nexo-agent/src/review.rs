//! The look at a long background command (`job_review`): a request of its own, apart from the
//! conversation and with no tools, weighs whether a shell job that has run past its time is still worth
//! waiting for. It can answer one word only, so it cannot start a diagnosis of its own: it reads the
//! command, how long it ran, whether it still prints and the end of what it printed, and the request it
//! was started for, and says CONTINUE or STOP.

use futures::StreamExt;
use nexo_core::message::{latest_person, result_text, Message, Part};
use nexo_core::provider::ModelRequest;
use nexo_core::stream::{Collector, StreamEvent, Usage};

use crate::client::{ModelClient, Target};

/// The system prompt of a review request (a recorder can tell that request apart by it).
pub const REVIEW_SYSTEM: &str = "You watch a shell command that an agent left running in the background while it \
works on a request. Decide whether it is still worth waiting for. Answer with exactly one word: CONTINUE or STOP. \
STOP when its output shows that it waits for input, loops on the same lines or fails over and over. Silence alone is \
no reason to stop: a server, a watcher, a build or a download may print nothing for long. CONTINUE when it is making \
progress, when it is quiet, or when you are not sure.";

/// Seconds between two looks at the running jobs.
pub const TICK_S: u64 = 15;
/// Characters of the end of the output, of the command and of the request a review is given.
const TAIL_CHARS: usize = 3000;
const COMMAND_CHARS: usize = 600;
const REQUEST_CHARS: usize = 600;

fn clip_end(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    format!("…{}", s.chars().skip(n - max).collect::<String>())
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max).collect::<String>())
}

/// The request job `id` was started for: the person's message before the call that started it. Not the latest one:
/// by then they may have asked for something else. Empty when the history no longer holds that call.
pub fn request_of(history: &[Message], id: u32) -> String {
    let said = format!("Started background job {id}:");
    let starts = |p: &Part| matches!(p, Part::ToolResult { content, .. } if result_text(content).starts_with(&said));
    let Some(at) = history.iter().rposition(|m| m.content.iter().any(starts)) else { return String::new() };
    let asked = latest_person(&history[..at]).map(|i| history[i].text()).unwrap_or_default();
    nexo_core::agent::person_words(&asked).to_string()
}

/// The one message of a review request.
pub fn prompt(command: &str, secs: u64, lines: usize, new: usize, tail: &str, request: &str) -> String {
    let tail = if tail.trim().is_empty() { "(nothing)".to_string() } else { clip_end(tail, TAIL_CHARS) };
    format!(
        "Request it was started for:\n{}\n\nBackground command:\n{}\n\nRunning for {} s; {} lines of output in all, {} of them \
         since the last look.\n\nEnd of its output:\n{}\n\nCONTINUE or STOP?",
        if request.trim().is_empty() { "(not known)".into() } else { clip(request.trim(), REQUEST_CHARS) },
        clip(command, COMMAND_CHARS),
        secs,
        lines,
        new,
        tail
    )
}

/// Whether the answer says STOP: the first of the two words it holds; neither is CONTINUE.
pub fn says_stop(answer: &str) -> bool {
    let a = answer.to_ascii_uppercase();
    match (a.find("STOP"), a.find("CONTINUE")) {
        (Some(s), Some(c)) => s < c,
        (Some(_), None) => true,
        _ => false,
    }
}

/// One review request: whether to stop, what it spent and the model.
pub async fn ask(
    client: &dyn ModelClient,
    target: &Target,
    retries: u32,
    prompt: String,
) -> anyhow::Result<(bool, Usage, String)> {
    let (_, cfg, model) = target.get();
    let mut req = ModelRequest::new(model.clone(), REVIEW_SYSTEM, vec![Message::user(prompt)]);
    // room for a model that reasons before it answers; the answer itself is one word
    req.max_tokens = 1024;
    req.temperature = Some(0.0);
    // one word of answer: the least thinking the model takes, not the session's level
    req.reasoning = nexo_providers::probe::side_reasoning(&cfg, &model);
    let mut stream = client.stream(&cfg, &req, retries).await?;
    let mut c = Collector::new();
    while let Some(ev) = stream.next().await {
        if let StreamEvent::Error(e) = &ev {
            anyhow::bail!("the review failed: {e}");
        }
        c.push(ev);
    }
    Ok((says_stop(&c.message().text()), c.usage, model))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_stop_stops() {
        assert!(says_stop("STOP"));
        assert!(says_stop("stop."));
        assert!(says_stop("STOP: it waits for input, not CONTINUE"));
        assert!(!says_stop("CONTINUE"));
        assert!(!says_stop("CONTINUE, do not STOP it"));
        assert!(!says_stop(""));
        assert!(!says_stop("maybe"));
    }

    #[test]
    fn a_job_is_weighed_by_the_request_that_started_it_and_not_for_its_silence() {
        let started = |id: u32| {
            let said = format!("Started background job {id}: `x`.");
            Message { role: nexo_core::message::Role::User, content: vec![Part::tool_result("c", said, false)].into() }
        };
        let mark = nexo_core::agent::PERSON_MARK;
        let history = [
            Message::user(format!("Git: clean\n\n{mark}\nserve the site")),
            started(1),
            Message::user("train the model"),
            started(12),
            Message::user("what is 2+2?"),
        ];
        assert_eq!(request_of(&history, 1), "serve the site");
        assert_eq!(request_of(&history, 12), "train the model");
        assert_eq!(request_of(&history, 2), "", "job 12 is not job 2, and the latest message is no stand-in");
        assert!(prompt("x", 1, 0, 0, "", "").contains("(not known)"));
        assert!(REVIEW_SYSTEM.contains("Silence alone is no reason to stop"));
    }

    #[test]
    fn the_prompt_holds_the_command_the_time_the_progress_and_the_end_of_the_output() {
        let tail = format!("{}\nlast line", "x".repeat(5000));
        let p = prompt("cargo test --workspace", 640, 1200, 0, &tail, "Fix the failing test");
        assert!(p.contains("cargo test --workspace") && p.contains("640 s") && p.contains("0 of them"));
        assert!(p.contains("last line") && p.contains("Fix the failing test"));
        assert!(p.len() < TAIL_CHARS + COMMAND_CHARS + REQUEST_CHARS + 600);
        assert!(prompt("sleep 900", 600, 0, 0, "", "").contains("(nothing)"));
    }
}

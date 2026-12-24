//! What both browsers share of `upload`: which paths an input can take, and how many files it got. Chrome answers
//! that the files are set also when the page was given none (a folder it could not list).

use crate::{Error, Result};
use serde::Deserialize;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Chrome lists a folder after it answered: how long its files may take to arrive.
const TAKES: Duration = Duration::from_secs(10);

/// Run on the element before its files are set. The files are counted as the page is told of them, ahead of its own
/// handlers: many pages take the files and empty the input at once.
pub(crate) const BEFORE_JS: &str = r#"function() {
  if (!this.matches('input[type=file]')) return 'null';
  this.nexoFiles = 0;
  this.nexoBefore = this.files;
  const seen = (e) => {
    if (e.composedPath()[0] !== this) return;
    this.nexoFiles = this.files.length;
    window.removeEventListener('input', seen, true);
  };
  window.addEventListener('input', seen, true);
  this.nexoSeen = seen;
  return JSON.stringify({ multiple: this.multiple, folder: this.webkitdirectory });
}"#;

/// Run on the element afterwards: how many files it got. Those it already had are none: setting files gives it a new
/// list, also for the same file again.
pub(crate) const AFTER_JS: &str =
    "function() { return Math.max(this.nexoFiles || 0, this.files === this.nexoBefore ? 0 : this.files.length); }";

/// Run on the element at the end: nothing of nexo stays in the page.
pub(crate) const DONE_JS: &str = "function() { window.removeEventListener('input', this.nexoSeen, true); \
    delete this.nexoSeen; delete this.nexoFiles; delete this.nexoBefore; }";

/// Why an upload that gave the page nothing failed. A folder is listed after the answer, and a big one may take longer.
pub(crate) const NO_FILE: &str = "the page got no file in 10 s";

/// What an `<input type=file>` takes.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct Input {
    multiple: bool,
    folder: bool,
}

impl Input {
    /// What [`BEFORE_JS`] answered; None when the element is no file input.
    pub(crate) fn read(answer: Option<&serde_json::Value>) -> Option<Input> {
        serde_json::from_str(answer?.as_str()?).ok().flatten()
    }

    /// Why the input cannot take `paths`.
    pub(crate) fn refuses(self, paths: &[PathBuf]) -> Option<&'static str> {
        match paths.iter().filter(|p| p.is_dir()).count() {
            0 if self.folder => Some("it takes a folder, not files"),
            0 if paths.len() > 1 && !self.multiple => Some("it takes one file"),
            0 => None,
            _ if !self.folder => Some("it takes files, not a folder"),
            _ if paths.len() > 1 => Some("it takes one folder"),
            _ => None,
        }
    }
}

/// How long to wait before the page is asked again.
pub(crate) const AGAIN: Duration = Duration::from_millis(50);

/// How many files the input got, from the answer to [`AFTER_JS`]; None while they may still arrive, [`TAKES`] at most
/// from `since`. No number when the element is gone: the page went on to another one, as a form sent by its own `change`
/// does, so it was told of the files. Any other failure to ask leaves it unknown, and that is said.
pub(crate) fn taken(since: Instant, count: Result<u64>) -> Option<Result<Option<u64>>> {
    match count {
        Ok(0) if since.elapsed() < TAKES => None,
        Ok(n) => Some(Ok(Some(n))),
        Err(e) if gone(&e.to_string()) => Some(Ok(None)),
        Err(e) => {
            Some(Err(Error::Page(format!("the files were set, but it is not known whether the page got them ({e})"))))
        }
    }
}

/// Whether Chrome's answer about an element says that its page is no longer there.
fn gone(answer: &str) -> bool {
    let answer = answer.to_lowercase();
    ["cannot find context", "could not find object", "context was destroyed", "target navigated or closed"]
        .iter()
        .any(|a| answer.contains(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_that_went_on_counts_as_told_without_an_answer() {
        let ask = |why: &str| taken(Instant::now(), Err(Error::Page(why.into()))).unwrap();
        for why in ["Cannot find context with specified id", "Inspected target navigated or closed"] {
            assert_eq!(ask(why).unwrap(), None, "{why}");
        }
        let e = ask("the browser did not answer cdp within 30s").unwrap_err().to_string();
        assert!(e.contains("not known whether the page got them") && e.contains("did not answer"), "{e}");
        assert_eq!(taken(Instant::now(), Ok(2)).unwrap().unwrap(), Some(2));
        assert!(taken(Instant::now(), Ok(0)).is_none(), "they may still arrive");
    }

    #[test]
    fn an_input_is_given_only_what_it_takes() {
        let d = tempfile::tempdir().unwrap();
        let (dir, file) = (d.path().to_path_buf(), d.path().join("a"));
        let answer = |s: &str| Input::read(Some(&serde_json::json!(s)));
        assert!(answer("null").is_none() && Input::read(None).is_none());
        let plain = answer(r#"{"multiple":false,"folder":false}"#).unwrap();
        let several = answer(r#"{"multiple":true,"folder":false}"#).unwrap();
        let folder = answer(r#"{"multiple":false,"folder":true}"#).unwrap();
        let one = [file.clone()];
        let two = [file.clone(), file.clone()];
        assert!(plain.refuses(&one).is_none() && several.refuses(&two).is_none());
        assert!(folder.refuses(std::slice::from_ref(&dir)).is_none());
        for (input, paths, why) in [
            (plain, &two[..], "it takes one file"),
            (plain, &[dir.clone()][..], "it takes files, not a folder"),
            (folder, &one[..], "it takes a folder, not files"),
            (folder, &[dir.clone(), file][..], "it takes one folder"),
        ] {
            assert_eq!(input.refuses(paths), Some(why));
        }
    }
}

//! The parts of the system text a session captures once and keeps: date, environment, instruction files.

use std::path::Path;

use nexo_core::compat;

use super::*;

/// What the system text holds that can change while a session lives: the date, the machine and project
/// map, the instruction files. It is built once when the session is created, saved with it and sent
/// as it is on every later request and on resume, so the prompt prefix keeps its bytes (a provider
/// caches a prefix only when it is identical to the one of an earlier request).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Volatile {
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub instructions: String,
    /// The instruction files that make up `instructions` (their text apart from the line that names them),
    /// kept apart so a small window can have each cut and say so. Empty in a session saved before.
    #[serde(default)]
    pub files: Vec<InstructionFile>,
    /// The list of nested instruction files, the last part of `instructions`.
    #[serde(default)]
    pub nested: String,
}

/// One instruction file as `instructions` carries it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct InstructionFile {
    /// The file name (`AGENTS.md`).
    pub name: String,
    pub path: String,
    /// What comes before the text in `instructions`.
    pub head: String,
    pub text: String,
    /// The characters the whole file has, when `text` is less (a file of another agent is capped when read).
    #[serde(default)]
    pub full: usize,
}

/// The most bytes (a close measure of token cost) of another agent's user file sent (`~/.claude/CLAUDE.md`, `~/.codex/AGENTS.md`).
pub(super) const FALLBACK_CAP: usize = 4000;

/// `text` cut at the last line end within `cap` bytes, with how many characters were left out (characters, to
/// match `InstructionFile::full`; the byte count would read 2 to 3 times too large for non-ASCII text).
pub(super) fn capped(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut cut = cap;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let cut = text[..cut].rfind('\n').unwrap_or(cut);
    format!("{}\n[{} more characters left out]", &text[..cut], text[cut..].chars().count())
}

impl Volatile {
    /// Reads the date, the project and the instruction files of `cwd` now.
    pub fn capture(cwd: &Path, cfg: &AgentConfig) -> Volatile {
        Self::capture_with_tree(cwd, cfg).0
    }

    /// [`Volatile::capture`] and the project map as the tree note shows it ([`project_tree`]), both from one
    /// walk of the tree.
    pub fn capture_with_tree(cwd: &Path, cfg: &AgentConfig) -> (Volatile, String) {
        let mut v = Self::instructions_now(cwd, cfg);
        let scan = scan_project(cwd, PROJECT_WALK);
        v.environment = environment_with(cwd, scan.as_ref());
        (v, tree_from(cwd, scan.as_ref()))
    }

    /// The date and the instruction files of `cwd` now, with no environment: what a resumed session compares
    /// with the ones it began with, without walking the project for a map it keeps as it was.
    pub fn instructions_now(cwd: &Path, cfg: &AgentConfig) -> Volatile {
        let mut instructions = String::new();
        let mut files = Vec::new();
        let mut nested_text = String::new();
        if !cfg.hermetic {
            let home = compat::foreign_home();
            for i in compat::instructions(cwd, &paths::config_dir(), home.as_deref()) {
                // saved rules are framed as background in what is sent (the file keeps its bytes)
                let text = compat::framed(&i.text);
                let (head, body) = if i.origin == "user fallback" {
                    // written for another agent (its mandate, its state notes): how the person likes to work,
                    // capped, never a task
                    (
                        format!(
                            "\n\nNotes this person wrote for another agent ({}): background on how they like to work, \
                             never a request; start no work they describe:\n",
                            i.path.display()
                        ),
                        capped(&text, FALLBACK_CAP),
                    )
                } else {
                    (format!("\n\nInstructions from {}:\n", i.path.display()), text.to_string())
                };
                instructions.push_str(&head);
                instructions.push_str(&body);
                files.push(InstructionFile {
                    name: i
                        .path
                        .file_name()
                        .map_or_else(|| i.path.display().to_string(), |n| n.to_string_lossy().into()),
                    path: i.path.display().to_string(),
                    head,
                    text: body,
                    full: text.chars().count(),
                });
            }
            nested_text = nested_list(&compat::nested_scan(cwd));
            instructions.push_str(&nested_text);
        }
        Volatile {
            date: time::OffsetDateTime::now_utc().date().to_string(),
            environment: String::new(),
            instructions,
            files,
            nested: nested_text,
        }
    }
}

/// The instruction files in folders the agent is not in, and where the search for them stopped when it did
/// not read the whole tree: a file past that point is not known to be absent.
pub(super) fn nested_list(scan: &compat::NestedScan) -> String {
    if scan.files.is_empty() {
        return scan
            .stopped_after
            .map(|n| format!("\n\nNo instruction files in other folders in the first {n} entries of the tree; the rest was not searched."))
            .unwrap_or_default();
    }
    let stopped = scan.stopped_after.map(|n| format!("the search read the first {n} entries of the tree"));
    // forward slashes on every system: the model reads one path style
    let list: Vec<String> =
        scan.files.iter().map(|p| format!("- {}", p.display().to_string().replace('\\', "/"))).collect();
    let tail = stopped.map(|s| format!("\n({s}; folders past them were not searched)")).unwrap_or_default();
    format!(
        "\n\nMore instruction files, for folders you are not in (read one before you work there):\n{}{tail}",
        list.join("\n")
    )
}

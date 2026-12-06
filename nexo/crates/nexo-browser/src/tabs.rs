//! The open tabs of the browser; the active one is where every other verb acts.

use chromiumoxide::cdp::browser_protocol::target::TargetId;
use chromiumoxide::page::Page;
use serde::Serialize;
use tokio::task::JoinHandle;

/// One open tab, as listed by [`crate::Browser::tabs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TabInfo {
    pub index: usize,
    pub title: String,
    pub url: String,
    /// True for the tab the other verbs act on.
    pub active: bool,
}

/// One tab of the person's browser as `all_tabs` lists it: what the tab strip shows, never the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnyTab {
    /// The browser's own id for the tab, which `close_tabs` takes.
    pub id: i64,
    pub window: i64,
    pub title: String,
    pub url: String,
    /// The selected tab of its window.
    pub active: bool,
    pub pinned: bool,
    /// One of the tabs a nexo session opened.
    pub nexo: bool,
}

/// What `close_tabs` did: the tabs closed, and the ones left open with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Closed {
    pub closed: Vec<i64>,
    pub skipped: Vec<(i64, String)>,
}

/// Never empty: a browser always keeps at least one tab.
pub(crate) struct Tabs {
    pub pages: Vec<Page>,
    pub current: usize,
    /// Event watchers of the tabs, aborted on close.
    pub tasks: Vec<JoinHandle<()>>,
    /// Tabs closed through [`crate::Browser::tab_close`], so a lagging target list does not bring them back.
    pub closed: Vec<TargetId>,
}

impl Tabs {
    pub fn new(first: Page, tasks: Vec<JoinHandle<()>>) -> Self {
        Self { pages: vec![first], current: 0, tasks, closed: Vec::new() }
    }

    pub fn active(&self) -> Page {
        self.pages[self.current].clone()
    }
}

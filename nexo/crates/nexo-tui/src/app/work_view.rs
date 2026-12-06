//! Opens the work-run graph. `/work` and the chip call this; the view itself lives in `views/work`.

use super::*;

impl App {
    /// Wake promptly for a hand-off, and check open boards (and the `/project` picker) at four Hz when idle.
    pub(crate) fn project_view_interval(&self) -> Option<std::time::Duration> {
        let pending = match self.modal.as_ref()? {
            Modal::Agents(v) => v.project_read_pending()?,
            Modal::Work(v) => v.project_read_pending(),
            Modal::Picker(p) => p.feed_pending()?,
            _ => return None,
        };
        Some(std::time::Duration::from_millis(if pending { 16 } else { 250 }))
    }

    pub(crate) fn poll_project_views(&mut self) {
        let changed = match self.modal.as_mut() {
            Some(Modal::Agents(v)) => v.poll_project_read(),
            Some(Modal::Work(v)) => v.poll_project_read(),
            Some(Modal::Picker(p)) => p.poll_feed(),
            _ => false,
        };
        self.dirty |= changed;
    }

    /// The graph of the live work run for this session, or a mounted project.
    /// Several runs open as a short list; none shows how to start one.
    pub(crate) fn open_work_view(&mut self) {
        let session = self.session_id.clone().unwrap_or_default();
        let mounted = self.mounted_projects.clone();
        let view = crate::views::work::WorkView::open(&session, &mounted);
        self.modal = Some(Modal::Work(Box::new(view)));
        self.dirty = true;
    }
}

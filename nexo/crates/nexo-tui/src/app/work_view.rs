//! Opens the work-run graph. `/work` and the chip call this; the view itself lives in `views/work`.

use super::*;

impl App {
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

//! Tabs: listing, opening, switching and closing.

use crate::*;

impl Browser {
    /// The open tabs in order, with the active one flagged. Tabs the page opened itself are included.
    pub async fn tabs(&self) -> Result<Vec<TabInfo>> {
        self.sync_tabs().await?;
        let (pages, current) = {
            let t = lock(&self.tabs);
            (t.pages.clone(), t.current)
        };
        let mut out = Vec::with_capacity(pages.len());
        for (index, page) in pages.iter().enumerate() {
            let title = page.get_title().await.ok().flatten().unwrap_or_default();
            let url = page.url().await.ok().flatten().unwrap_or_default();
            out.push(TabInfo { index, title, url, active: index == current });
        }
        Ok(out)
    }

    /// Opens a tab on this URL, makes it the active one and returns its index.
    pub async fn tab_new(&self, url: &str) -> Result<usize> {
        let target = platform::navigable(url);
        platform::check_scheme(target.as_ref())?;
        self.sync_tabs().await?;
        let page = self.chrome.new_page("about:blank").await?;
        let tasks = self.buffers.watch(&page).await?;
        let index = {
            let mut t = lock(&self.tabs);
            t.pages.push(page.clone());
            t.tasks.extend(tasks);
            t.current = t.pages.len() - 1;
            t.current
        };
        if target != "about:blank" {
            page.goto(target.as_ref()).await?;
        }
        Ok(index)
    }

    /// Makes the tab with this index (as listed by [`Browser::tabs`]) the one the other verbs act on.
    pub async fn tab_switch(&self, index: usize) -> Result<()> {
        self.sync_tabs().await?;
        let page = {
            let mut t = lock(&self.tabs);
            let page = t.pages.get(index).cloned().ok_or_else(|| no_tab(index))?;
            t.current = index;
            page
        };
        page.bring_to_front().await?;
        Ok(())
    }

    /// Closes the tab with this index. The last tab cannot be closed; use [`Browser::close`].
    pub async fn tab_close(&self, index: usize) -> Result<()> {
        self.sync_tabs().await?;
        let (page, next) = {
            let mut t = lock(&self.tabs);
            if index >= t.pages.len() {
                return Err(no_tab(index));
            }
            if t.pages.len() == 1 {
                return Err(Error::Unusable { target: index.to_string(), reason: "it is the last tab".to_string() });
            }
            let page = t.pages.remove(index);
            t.closed.push(page.target_id().clone());
            if index < t.current || t.current >= t.pages.len() {
                t.current = t.current.saturating_sub(1);
            }
            (page, t.active())
        };
        // Page.close runs beforeunload and can wait indefinitely for a human.
        use chromiumoxide::cdp::browser_protocol::target::CloseTargetParams;
        self.chrome.execute(CloseTargetParams::new(page.target_id().clone())).await?;
        next.bring_to_front().await?;
        Ok(())
    }
}

//! Loading and reading the page: navigation, history, screenshots, text, snapshots and script evaluation.

use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::page::ScreenshotParams;

use crate::*;

impl Browser {
    /// Loads a URL. A local path (`C:\Users\me\page.html`, `/tmp/page.html`) is opened as a `file://` URL.
    pub async fn navigate(&self, url: &str) -> Result<()> {
        let target = platform::navigable(url);
        platform::check_scheme(target.as_ref())?;
        self.page().goto(target.as_ref()).await?;
        Ok(())
    }

    /// PNG bytes of the viewport, or of the whole page.
    pub async fn screenshot(&self, full_page: bool) -> Result<Vec<u8>> {
        let params = ScreenshotParams::builder().format(CaptureScreenshotFormat::Png).full_page(full_page).build();
        Ok(self.page().screenshot(params).await?)
    }

    /// Visible text of the page, or of the first element matching the CSS selector. Without a selector it is the
    /// main content of the page (see [`Browser::page_text`]).
    pub async fn read_text(&self, selector: Option<&str>) -> Result<String> {
        Ok(self.page_text(selector).await?.text)
    }

    /// Plain text of the page. With a CSS selector: the first element matching it. Without one: the main content,
    /// the `<article>` or `<main>` (or `role=main`) holding most of the text, else the densest block of
    /// paragraphs, else the whole body; [`PageText::source`] says which, so a caller can ask for `body` when the
    /// pick was too narrow.
    pub async fn page_text(&self, selector: Option<&str>) -> Result<PageText> {
        #[derive(Deserialize)]
        struct Reply {
            found: bool,
            text: String,
            source: String,
        }
        let arg = serde_json::to_string(&selector)?;
        // The page answers with a string: a bare null does not cross the protocol reliably, and the text may be empty.
        let js = format!("({PAGE_TEXT_JS})({arg})");
        let reply: Reply = serde_json::from_str(&self.eval_as::<String>(&js).await?)?;
        if reply.found {
            Ok(PageText { text: reply.text, source: reply.source })
        } else {
            Err(Error::NotFound(selector.unwrap_or("body").to_string()))
        }
    }

    /// The actionable elements of the page, each carrying a ref that [`Browser::click`] accepts.
    pub async fn snapshot(&self) -> Result<Snapshot> {
        let opts = ReadPageOptions { filter: Filter::Interactive, depth: 1_000, ..Default::default() };
        let reply: snapshot::TreeReply =
            serde_json::from_str(&self.eval_as::<String>(&snapshot::tree_call(&opts)).await?)?;
        Ok(Snapshot { elements: reply.elements() })
    }

    /// The page as a tree: with [`Filter::All`] headings, landmarks, lists, tables, images, text and elements that
    /// are not visible (marked), with [`Filter::Interactive`] only the visible actionable ones. Every element that can
    /// be pointed at carries a ref `e3` that click, fill, hover and the rest accept, the same refs as
    /// [`Browser::snapshot`]. `ref_id` reads the subtree of one element; a ref that matches nothing is
    /// [`Error::NotFound`].
    pub async fn read_page(&self, opts: &ReadPageOptions) -> Result<PageTree> {
        if let Some(r) = &opts.ref_id {
            if !is_ref(r) {
                return Err(Error::Unusable {
                    target: r.clone(),
                    reason: "ref_id must be a ref such as e12".to_string(),
                });
            }
        }
        let reply: snapshot::TreeReply =
            serde_json::from_str(&self.eval_as::<String>(&snapshot::tree_call(opts)).await?)?;
        if !reply.found {
            return Err(Error::NotFound(opts.ref_id.clone().unwrap_or_default()));
        }
        Ok(snapshot::render_tree(&reply, opts))
    }

    /// Goes one page back in the history of the active tab.
    pub async fn back(&self) -> Result<()> {
        self.step_history("back", -1).await
    }

    /// Goes one page forward in the history of the active tab.
    pub async fn forward(&self) -> Result<()> {
        self.step_history("forward", 1).await
    }

    /// Reloads the active tab and waits for it to load.
    pub async fn reload(&self) -> Result<()> {
        self.page().reload().await?;
        Ok(())
    }

    /// Runs JavaScript in the page (promises are awaited) and returns the result as JSON text, `undefined` when
    /// there is none. A script that throws is an error.
    pub async fn eval(&self, js: &str) -> Result<String> {
        let params = EvaluateParams::builder().expression(js).build().map_err(Error::Config)?;
        let result = self.page().evaluate_expression(params).await?;
        Ok(result.value().map_or_else(|| "undefined".to_string(), |v| v.to_string()))
    }
}

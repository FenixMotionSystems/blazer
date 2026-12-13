//! One interface, two transports.
//!
//! Every `browser_*` tool the model sees is written against [`Engine`], so the
//! tool names and their arguments do not change with the browser that happens
//! to be installed. What changes is underneath: Chrome, Chromium and Brave
//! speak CDP (`chromiumoxide`), and Firefox, Edge, Safari and their relatives
//! speak WebDriver BiDi through their own driver.
//!
//! A transport that cannot do something says so (see [`unsupported`]) instead
//! of pretending: the accessibility tree of a page is a CDP read, and a BiDi
//! session answers with the reason and what to use instead.

use async_trait::async_trait;
use serde_json::Value;

use super::detect::BrowserProtocol;

/// One page as the transport sees it, after a navigation or on demand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageInfo {
    pub title: String,
    pub url: String,
}

/// What a click points at. The model's `browser_click` accepts either, and the
/// transport decides how to turn it into a real event.
#[derive(Debug, Clone)]
pub enum ClickTarget {
    Selector(String),
    Point { x: f64, y: f64 },
}

/// A line the page printed to its console. `level` is the browser's own name
/// for it (`log`, `warn`, `error`…), already lowercased.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleMessage {
    pub level: String,
    pub text: String,
}

/// The one error a transport gives for an action it does not implement. The
/// text names the action, the transport in force and the way out, because the
/// model reads it and has to be able to choose a different path.
pub fn unsupported(action: &str, transport: BrowserProtocol, instead: &str) -> anyhow::Error {
    let name = match transport {
        BrowserProtocol::Cdp => "CDP",
        BrowserProtocol::Bidi => "WebDriver BiDi",
    };
    anyhow::anyhow!(
        "`{action}` no está disponible con el transporte {name} en esta versión de Blazer. \
         {instead}\n`{action}` is not available over the {name} transport in this Blazer \
         version. {instead}"
    )
}

/// What every browser tool needs from whichever transport is driving. All of
/// it is async and `&mut self`: the slot hands the session out behind its own
/// lock, one call at a time.
#[async_trait]
pub trait Engine: Send {
    fn protocol(&self) -> BrowserProtocol;

    /// The display name of the browser in front (`Firefox`, `Chromium`…), for
    /// messages that tell the person which one they are looking at.
    fn browser_name(&self) -> &'static str;

    /// Navigate and return the page it landed on (a redirect changes the URL).
    async fn navigate(&mut self, url: &str) -> anyhow::Result<PageInfo>;

    /// Title and URL as they are right now.
    async fn info(&mut self) -> anyhow::Result<PageInfo>;

    /// PNG bytes of the viewport, the whole document, or one element.
    async fn screenshot(
        &mut self,
        full_page: bool,
        selector: Option<&str>,
    ) -> anyhow::Result<Vec<u8>>;

    /// Click, and answer with the sentence the tool returns to the model.
    async fn click(&mut self, target: ClickTarget) -> anyhow::Result<String>;

    /// Type into an element (or the focused one), and answer with the sentence
    /// the tool returns.
    async fn type_text(&mut self, selector: Option<&str>, text: &str) -> anyhow::Result<String>;

    /// Evaluate a script and hand back its value as JSON.
    async fn evaluate(&mut self, script: &str) -> anyhow::Result<Value>;

    /// The page's HTML as it stands after its scripts ran.
    async fn html(&mut self) -> anyhow::Result<String>;

    /// Set the viewport and answer with what was applied.
    async fn resize(&mut self, width: u32, height: u32, mobile: bool) -> anyhow::Result<String>;

    /// Console lines collected since the session opened, filtered by level
    /// (`all` for everything).
    async fn console(&mut self, level: &str) -> Vec<ConsoleMessage>;

    /// The accessibility tree, rendered as the compact `[ref=…] role "name"`
    /// lines `browser_snapshot` returns. CDP only.
    async fn accessibility_snapshot(&mut self) -> anyhow::Result<String>;

    /// Click the element a `browser_snapshot` ref points at. CDP only: the refs
    /// are CDP backend node ids.
    async fn click_ax(&mut self, ref_id: i64) -> anyhow::Result<String>;

    /// Wait for the page to finish navigating, whatever started it.
    async fn wait_for_navigation(&mut self) -> anyhow::Result<()>;

    /// Close the browser (or end the session and stop the driver).
    async fn close(&mut self) -> anyhow::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal names the action, the transport and the way out, in both
    /// languages: it is what the model reads when it picked a path the
    /// transport does not have.
    #[test]
    fn unsupported_names_action_transport_and_way_out() {
        let error = unsupported(
            "browser_snapshot",
            BrowserProtocol::Bidi,
            "Usa browser_content o browser_evaluate.",
        )
        .to_string();
        assert!(error.contains("browser_snapshot"), "{error}");
        assert!(error.contains("WebDriver BiDi"), "{error}");
        assert!(error.contains("browser_content"), "{error}");
        assert!(error.contains("is not available"), "{error}");
    }
}

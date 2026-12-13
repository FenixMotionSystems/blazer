//! The CDP transport's operations: the Chromium family, through
//! `chromiumoxide`.
//!
//! Chrome, Chromium and Brave are driven the way Blazer has always driven
//! them: the browser itself is the server, no WebDriver binary in between.
//! What changed with the BiDi lot is the interface: the tools speak [`Engine`],
//! so these operations are one implementation of it and not the only one. The
//! session's own lifecycle (launch, reconnect, console subscription) stays in
//! [`super::session`].

use async_trait::async_trait;
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::page::ScreenshotParams;
use std::sync::atomic::Ordering;

use super::detect::BrowserProtocol;
use super::engine::{ClickTarget, ConsoleMessage, Engine, PageInfo};
use super::session::BrowserSession;

#[async_trait]
impl Engine for BrowserSession {
    fn protocol(&self) -> BrowserProtocol {
        BrowserProtocol::Cdp
    }

    fn browser_name(&self) -> &'static str {
        self.browser_name
    }

    async fn navigate(&mut self, url: &str) -> anyhow::Result<PageInfo> {
        self.page.goto(url).await?;
        self.info().await
    }

    async fn info(&mut self) -> anyhow::Result<PageInfo> {
        let title = self.page.get_title().await?.unwrap_or_default();
        let url = self.page.url().await?.unwrap_or_default();
        Ok(PageInfo { title, url })
    }

    async fn screenshot(
        &mut self,
        full_page: bool,
        selector: Option<&str>,
    ) -> anyhow::Result<Vec<u8>> {
        use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
        if let Some(selector) = selector {
            let el = self
                .page
                .find_element(selector)
                .await
                .map_err(|_| anyhow::anyhow!("Element not found: {}", selector))?;
            return Ok(el.screenshot(CaptureScreenshotFormat::Png).await?);
        }
        let params = ScreenshotParams::builder()
            .format(CaptureScreenshotFormat::Png)
            .full_page(full_page)
            .build();
        Ok(self.page.screenshot(params).await?)
    }

    async fn click(&mut self, target: ClickTarget) -> anyhow::Result<String> {
        match target {
            ClickTarget::Selector(selector) => {
                self.page
                    .find_element(selector.as_str())
                    .await
                    .map_err(|_| anyhow::anyhow!("Element not found: {}", selector))?
                    .click()
                    .await?;
                Ok(format!("Clicked element: {}", selector))
            }
            ClickTarget::Point { x, y } => {
                self.page
                    .click(chromiumoxide::layout::Point::new(x, y))
                    .await?;
                Ok(format!("Clicked at ({}, {})", x, y))
            }
        }
    }

    async fn type_text(&mut self, selector: Option<&str>, text: &str) -> anyhow::Result<String> {
        let el = if let Some(selector) = selector {
            self.page.find_element(selector).await
        } else {
            self.page.find_element(":focus").await
        }
        .map_err(|_| {
            anyhow::anyhow!(
                "Target element not found (no selector specified and no element currently focused)."
            )
        })?;
        el.type_str(text).await?;
        Ok(format!("Typed {} chars", text.len()))
    }

    async fn evaluate(&mut self, script: &str) -> anyhow::Result<serde_json::Value> {
        let result = self.page.evaluate(script).await?;
        Ok(result.value().cloned().unwrap_or(serde_json::Value::Null))
    }

    async fn html(&mut self) -> anyhow::Result<String> {
        Ok(self.page.content().await?)
    }

    async fn resize(&mut self, width: u32, height: u32, mobile: bool) -> anyhow::Result<String> {
        let dsf = if mobile { 2.0 } else { 1.0 };
        self.page
            .execute(
                SetDeviceMetricsOverrideParams::builder()
                    .width(width as i64)
                    .height(height as i64)
                    .device_scale_factor(dsf)
                    .mobile(mobile)
                    .build()
                    .unwrap(),
            )
            .await?;
        // Enable touch emulation for mobile presets
        if mobile {
            use chromiumoxide::cdp::browser_protocol::emulation::SetTouchEmulationEnabledParams;
            self.page
                .execute(
                    SetTouchEmulationEnabledParams::builder()
                        .enabled(true)
                        .max_touch_points(5)
                        .build()
                        .unwrap(),
                )
                .await?;
        }
        Ok(format!(
            "Viewport set to {}×{} (mobile={}, dsf={})",
            width, height, mobile, dsf
        ))
    }

    async fn console(&mut self, level: &str) -> Vec<ConsoleMessage> {
        self.console_log
            .lock()
            .await
            .iter()
            .filter(|m| level == "all" || m.level == level)
            .cloned()
            .collect()
    }

    async fn accessibility_snapshot(&mut self) -> anyhow::Result<String> {
        use chromiumoxide::cdp::browser_protocol::accessibility::GetFullAxTreeParams;

        let resp = self
            .page
            .execute(GetFullAxTreeParams::builder().build())
            .await?;

        let nodes = &resp.result.nodes;

        // Build a child map: parent_id -> list of child node_ids
        let mut children_map: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut node_map: std::collections::HashMap<
            String,
            &chromiumoxide::cdp::browser_protocol::accessibility::AxNode,
        > = std::collections::HashMap::new();
        for node in nodes {
            node_map.insert(node.node_id.inner().clone(), node);
            if let Some(ref parent_id) = node.parent_id {
                children_map
                    .entry(parent_id.inner().clone())
                    .or_default()
                    .push(node.node_id.inner().clone());
            }
        }

        fn extract_text(
            ax_val: Option<&chromiumoxide::cdp::browser_protocol::accessibility::AxValue>,
        ) -> String {
            ax_val
                .and_then(|v| v.value.as_ref())
                .map(|v| {
                    let s = v.to_string();
                    // Strip surrounding quotes if present
                    let s = s.trim_matches('"');
                    // Truncate long names
                    if s.len() > 80 {
                        format!("{}…", crate::char_safe_prefix(s, 79))
                    } else {
                        s.to_string()
                    }
                })
                .unwrap_or_default()
        }

        fn render_tree(
            node_id: &str,
            node_map: &std::collections::HashMap<
                String,
                &chromiumoxide::cdp::browser_protocol::accessibility::AxNode,
            >,
            children_map: &std::collections::HashMap<String, Vec<String>>,
            depth: usize,
            output: &mut String,
        ) {
            if let Some(node) = node_map.get(node_id) {
                if node.ignored {
                    return;
                }
                let indent = "  ".repeat(depth);
                let role = extract_text(node.role.as_ref());
                let name = extract_text(node.name.as_ref());
                let backend_id = node.backend_dom_node_id.map(|id| *id.inner()).unwrap_or(0);

                if name.is_empty() {
                    output.push_str(&format!("{}[ref={}] {}\n", indent, backend_id, role));
                } else {
                    output.push_str(&format!(
                        "{}[ref={}] {} \"{}\"\n",
                        indent, backend_id, role, name
                    ));
                }

                if let Some(child_ids) = children_map.get(node_id) {
                    for child_id in child_ids {
                        render_tree(child_id, node_map, children_map, depth + 1, output);
                    }
                }
            }
        }

        // Find root nodes (no parent)
        let mut roots: Vec<String> = nodes
            .iter()
            .filter(|n| n.parent_id.is_none() && !n.ignored)
            .map(|n| n.node_id.inner().clone())
            .collect();
        // If all nodes have parents (shouldn't happen), just start from first non-ignored
        if roots.is_empty() {
            if let Some(first) = nodes.iter().find(|n| !n.ignored) {
                roots.push(first.node_id.inner().clone());
            }
        }

        let mut output = String::with_capacity(4096);
        for root in &roots {
            render_tree(root, &node_map, &children_map, 0, &mut output);
        }

        if output.is_empty() {
            Ok("Accessibility tree is empty.".to_string())
        } else {
            Ok(output)
        }
    }

    async fn click_ax(&mut self, ref_id: i64) -> anyhow::Result<String> {
        use chromiumoxide::cdp::browser_protocol::dom::BackendNodeId;
        use chromiumoxide::cdp::browser_protocol::dom::ResolveNodeParams;
        use chromiumoxide::cdp::js_protocol::runtime::CallFunctionOnParams;

        // Resolve backend_dom_node_id → RemoteObject
        let resolve_resp = self
            .page
            .execute(
                ResolveNodeParams::builder()
                    .backend_node_id(BackendNodeId::new(ref_id))
                    .build(),
            )
            .await?;

        let object_id = resolve_resp
            .result
            .object
            .object_id
            .ok_or_else(|| anyhow::anyhow!("Could not resolve element ref={}", ref_id))?;

        // Click via JS .click()
        self.page
            .execute(
                CallFunctionOnParams::builder()
                    .function_declaration("function() { this.click(); }".to_string())
                    .object_id(object_id)
                    .build()
                    .map_err(|e| anyhow::anyhow!("Failed to build call: {}", e))?,
            )
            .await?;

        Ok(format!("Clicked element ref={}", ref_id))
    }

    async fn wait_for_navigation(&mut self) -> anyhow::Result<()> {
        self.page.wait_for_navigation().await?;
        Ok(())
    }

    async fn close(&mut self) -> anyhow::Result<()> {
        self.closing.store(true, Ordering::Relaxed);
        self.browser.close().await?;
        Ok(())
    }
}

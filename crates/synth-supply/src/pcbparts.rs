// SPDX-License-Identifier: Apache-2.0

//! Client for the pcbparts MCP server (<https://pcbparts.dev>), the
//! hosted sibling of <https://github.com/Averyy/pcbparts-mcp>: one
//! stateless Streamable-HTTP MCP endpoint in front of JLCPCB's whole
//! catalogue (parametric search over a daily snapshot, live stock
//! checks), plus Mouser and DigiKey lookups.
//!
//! Synth does not vendor that Python server; it speaks its protocol
//! natively. `tools/call` over HTTP, accepting either a plain JSON
//! body or the `text/event-stream` framing the server sends, and
//! preferring `structuredContent` when present. No API key is needed
//! for the hosted endpoint; Mouser/DigiKey answers there share a
//! daily quota across callers. Set `SYNTH_PCBPARTS_MCP_URL` to point
//! at a self-hosted instance, or `SYNTH_PCBPARTS_DISABLED=1` to turn
//! this source off entirely (the direct JLCPCB search still runs).

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use crate::types::{PartCandidate, SupplyError};

/// The hosted pcbparts endpoint (no auth).
pub const DEFAULT_PCBPARTS_ENDPOINT: &str = "https://pcbparts.dev/mcp";

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether env configuration turns the pcbparts source off.
#[must_use]
pub fn env_disabled() -> bool {
    matches!(
        std::env::var("SYNTH_PCBPARTS_DISABLED")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// MCP client for one pcbparts endpoint.
#[derive(Debug, Clone)]
pub struct PcbpartsClient {
    client: reqwest::Client,
    endpoint: String,
    next_id: std::sync::Arc<AtomicU64>,
}

impl PcbpartsClient {
    /// Client for `SYNTH_PCBPARTS_MCP_URL`, else the hosted endpoint.
    #[must_use]
    pub fn from_env() -> Self {
        let endpoint = std::env::var("SYNTH_PCBPARTS_MCP_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_PCBPARTS_ENDPOINT.to_string());
        Self::with_endpoint(endpoint)
    }

    #[must_use]
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .user_agent("Synth-EDA/0.1 (pcbparts-mcp client)")
                .timeout(TIMEOUT)
                .build()
                .unwrap_or_default(),
            endpoint: endpoint.into(),
            next_id: std::sync::Arc::new(AtomicU64::new(1)),
        }
    }

    /// The endpoint this client talks to.
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Call one pcbparts MCP tool and return its structured result:
    /// `structuredContent` when the server provides it, else the
    /// tool's text content parsed as JSON, else the raw content.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, SupplyError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let resp = self
            .client
            .post(&self.endpoint)
            .header("Accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| unavailable(format!("pcbparts could not be reached: {e}")))?;
        if !resp.status().is_success() {
            return Err(unavailable(format!(
                "pcbparts answered HTTP {}",
                resp.status()
            )));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| unavailable(format!("pcbparts answer could not be read: {e}")))?;
        let envelope = parse_envelope(&text)?;
        if let Some(error) = envelope.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown JSON-RPC error");
            return Err(unavailable(format!("pcbparts error: {message}")));
        }
        let result = envelope
            .get("result")
            .ok_or_else(|| unavailable("pcbparts answer carries no result".to_string()))?;
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            let message = result_text(result).unwrap_or_else(|| "tool error".to_string());
            return Err(unavailable(format!("pcbparts {name}: {message}")));
        }
        Ok(structured_or_text(result))
    }

    /// Parametric keyword search over JLCPCB's in-stock catalogue
    /// (`jlc_search`): plain words become spec/package/part-type
    /// filters server-side, basic/preferred (no loading fee) parts
    /// rank first.
    pub async fn search_jlc(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<PartCandidate>, SupplyError> {
        let limit = u64::try_from(limit.clamp(1, 100)).unwrap_or(20);
        let value = self
            .call_tool("jlc_search", json!({ "query": query, "limit": limit }))
            .await?;
        Ok(candidates_from_search(&value))
    }

    /// Live stock check (`jlc_stock_check`): reaches the whole
    /// catalogue including parts under the snapshot's stock floor.
    pub async fn stock_check(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<PartCandidate>, SupplyError> {
        let limit = u64::try_from(limit.clamp(1, 100)).unwrap_or(20);
        let value = self
            .call_tool(
                "jlc_stock_check",
                json!({ "query": query, "limit": limit, "min_stock": 0 }),
            )
            .await?;
        Ok(candidates_from_search(&value))
    }

    /// Full details for one part by LCSC code (`jlc_get_part`), raw —
    /// the shape carries price tiers, datasheet links and specs whose
    /// exact spelling varies by part, so callers get it verbatim.
    pub async fn get_part(&self, lcsc: &str) -> Result<Value, SupplyError> {
        self.call_tool("jlc_get_part", json!({ "lcsc": lcsc }))
            .await
    }

    /// Full details for one part by manufacturer part number, raw.
    pub async fn get_part_by_mpn(&self, mpn: &str) -> Result<Value, SupplyError> {
        self.call_tool("jlc_get_part", json!({ "mpn": mpn })).await
    }

    /// Pin names/numbers from the EasyEDA symbol (`jlc_get_pinout`).
    pub async fn get_pinout(&self, lcsc: &str, footprint: bool) -> Result<Value, SupplyError> {
        self.call_tool(
            "jlc_get_pinout",
            json!({ "lcsc": lcsc, "footprint": footprint }),
        )
        .await
    }

    /// Alternatives for an LCSC code, checked against compatibility
    /// rules server-side (`jlc_find_alternatives`), raw.
    pub async fn find_alternatives(&self, lcsc: &str, limit: usize) -> Result<Value, SupplyError> {
        let limit = u64::try_from(limit.clamp(1, 100)).unwrap_or(20);
        self.call_tool(
            "jlc_find_alternatives",
            json!({ "lcsc": lcsc, "limit": limit }),
        )
        .await
    }

    /// Live Mouser price/stock/datasheet for a manufacturer part
    /// number (`mouser_get_part`), raw.
    pub async fn mouser_get_part(&self, part_number: &str) -> Result<Value, SupplyError> {
        self.call_tool("mouser_get_part", json!({ "part_number": part_number }))
            .await
    }

    /// Live DigiKey price/stock/datasheet for a manufacturer part
    /// number (`digikey_get_part`), raw.
    pub async fn digikey_get_part(&self, part_number: &str) -> Result<Value, SupplyError> {
        self.call_tool("digikey_get_part", json!({ "part_number": part_number }))
            .await
    }
}

impl Default for PcbpartsClient {
    fn default() -> Self {
        Self::from_env()
    }
}

fn unavailable(reason: String) -> SupplyError {
    SupplyError::ProviderUnavailable {
        distributor: "pcbparts".to_string(),
        reason,
    }
}

/// Parse a response body that may be plain JSON or SSE-framed
/// (`event: message` / `data: …` lines); the last data frame wins.
fn parse_envelope(body: &str) -> Result<Value, SupplyError> {
    let trimmed = body.trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Ok(value);
    }
    let mut last: Option<Value> = None;
    for line in trimmed.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(value) = serde_json::from_str::<Value>(data.trim())
        {
            last = Some(value);
        }
    }
    last.ok_or_else(|| unavailable("pcbparts did not answer with JSON".to_string()))
}

fn result_text(result: &Value) -> Option<String> {
    result
        .get("content")?
        .as_array()?
        .iter()
        .find_map(|item| item.get("text").and_then(Value::as_str))
        .map(ToString::to_string)
}

fn structured_or_text(result: &Value) -> Value {
    if let Some(structured) = result.get("structuredContent") {
        return structured.clone();
    }
    if let Some(text) = result_text(result)
        && let Ok(parsed) = serde_json::from_str::<Value>(&text)
    {
        return parsed;
    }
    result.clone()
}

fn text_field(obj: &Value, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn u64_field(obj: &Value, key: &str) -> Option<u64> {
    obj.get(key).and_then(Value::as_u64)
}

fn candidate_from(obj: &Value) -> PartCandidate {
    let mut candidate = PartCandidate::new("JLCPCB (via pcbparts)");
    candidate.lcsc_pn = text_field(obj, "lcsc")
        .or_else(|| text_field(obj, "componentCode"))
        .or_else(|| text_field(obj, "productCode"));
    candidate.mpn = text_field(obj, "model")
        .or_else(|| text_field(obj, "mpn"))
        .or_else(|| text_field(obj, "componentModelEn"))
        .or_else(|| text_field(obj, "productModel"));
    candidate.manufacturer = text_field(obj, "manufacturer")
        .or_else(|| text_field(obj, "componentBrandEn"))
        .or_else(|| text_field(obj, "brandNameEn"));
    candidate.package = text_field(obj, "package")
        .or_else(|| text_field(obj, "componentSpecificationEn"))
        .or_else(|| text_field(obj, "encapStandard"));
    candidate.description = text_field(obj, "description")
        .or_else(|| text_field(obj, "describe"))
        .or_else(|| text_field(obj, "title"))
        .or_else(|| text_field(obj, "productNameEn"));
    candidate.category = text_field(obj, "category").or_else(|| text_field(obj, "firstSortName"));
    candidate.subcategory =
        text_field(obj, "subcategory").or_else(|| text_field(obj, "secondSortName"));
    candidate.stock_qty = u64_field(obj, "stock").or_else(|| u64_field(obj, "stockCount"));
    candidate.in_stock = candidate.stock_qty.is_some_and(|q| q > 0);
    candidate.library_type = text_field(obj, "library_type");
    candidate.preferred = obj
        .get("preferred")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || candidate.library_type.as_deref() == Some("preferred");
    candidate.unit_price_usd = obj.get("price").and_then(Value::as_f64);
    candidate.datasheet_url =
        text_field(obj, "datasheet_pdf").or_else(|| text_field(obj, "dataManualUrl"));
    if let Some(specs) = obj.get("specs").filter(|s| !s.is_null()) {
        candidate.specs = Some(specs.clone());
    }
    candidate
}

/// Map a `jlc_search`/`jlc_stock_check` answer (`results` array) to
/// candidates. A shape without `results` (an error document, a single
/// part) yields no candidates rather than a guess.
#[must_use]
pub fn candidates_from_search(value: &Value) -> Vec<PartCandidate> {
    let Some(results) = value.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    results.iter().map(candidate_from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_json_envelope() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"results":[]}}}"#;
        let env = parse_envelope(body).expect("json");
        assert_eq!(
            structured_or_text(env.get("result").unwrap()),
            json!({"results": []})
        );
    }

    #[test]
    fn parses_sse_framed_envelope() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"{\\\"results\\\":[]}\"}]}}\n\n";
        let env = parse_envelope(body).expect("sse");
        let result = env.get("result").unwrap();
        assert_eq!(structured_or_text(result), json!({"results": []}));
    }

    #[test]
    fn maps_search_result_fields() {
        let value = json!({
            "results": [{
                "lcsc": "C608041", "model": "102010328", "manufacturer": "Seeed",
                "package": "SMD,21x17.8mm", "stock": 147, "price": 9.086,
                "library_type": "extended", "preferred": false,
                "category": "Development Boards & Tools", "description": "XIAO SAMD21"
            }]
        });
        let candidates = candidates_from_search(&value);
        assert_eq!(candidates.len(), 1);
        let c = &candidates[0];
        assert_eq!(c.lcsc_pn.as_deref(), Some("C608041"));
        assert_eq!(c.mpn.as_deref(), Some("102010328"));
        assert_eq!(c.stock_qty, Some(147));
        assert!(c.in_stock);
        assert_eq!(c.library_type.as_deref(), Some("extended"));
    }

    #[test]
    fn garbage_body_is_unavailable_not_a_panic() {
        assert!(parse_envelope("not json at all").is_err());
        assert!(parse_envelope("").is_err());
    }
}

// SPDX-License-Identifier: Apache-2.0

//! What LCSC lists under a part number: the manufacturer's part number, its
//! maker, its package and its title, so a part's LCSC number can be checked
//! against the part it is meant to order (`synth_registry::check_lcsc_record`).
//!
//! Records are kept on disk for [`MAX_AGE_DAYS`], so qualifying a registry
//! twice asks LCSC once, and a number LCSC has no part for is kept as such.
//! Only those four fields are kept, never LCSC's document.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use synth_registry::{LcscLookup, LcscRecord};

/// LCSC's product record, by `productCode`.
pub const DEFAULT_PRODUCT_ENDPOINT: &str = "https://wmsc.lcsc.com/ftps/wm/product/detail";

/// JLC's parts catalogue, which sells by the same numbers. LCSC's product
/// record is empty for some numbers JLC still sells (C18921, the MP2307DN),
/// so a number LCSC has no record of is looked up here before it is called
/// made up.
pub const DEFAULT_CATALOGUE_ENDPOINT: &str = crate::lcsc::DEFAULT_LCSC_ENDPOINT;

/// How long a kept record is trusted.
pub const MAX_AGE_DAYS: i64 = 30;

/// The least time between two requests to LCSC.
const SPACING: Duration = Duration::from_millis(500);

/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(15);

/// LCSC's product API sits behind a CDN that turns away unrecognised agents
/// before it answers (see `fetch_lcsc_footprint_svg` in synth-cli).
const BROWSER_AGENT: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/120.0 Safari/537.36"
);

#[derive(Serialize, Deserialize)]
struct Kept {
    fetched_at: DateTime<Utc>,
    /// `None` when LCSC has no part under the number.
    record: Option<LcscRecord>,
}

/// Whether `code` is an LCSC part number: `C` and digits. Nothing else is
/// put into a request.
#[must_use]
pub fn is_lcsc_number(code: &str) -> bool {
    code.strip_prefix('C')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

/// Read LCSC's answer for one number: a record, or that it has no such part.
///
/// # Errors
/// When LCSC cannot be reached, or answers with something that is not its
/// product document.
pub async fn fetch_product(
    client: &reqwest::Client,
    endpoint: &str,
    code: &str,
) -> Result<LcscLookup, String> {
    let response = client
        .get(endpoint)
        .query(&[("productCode", code)])
        .send()
        .await
        .map_err(|e| format!("LCSC could not be reached: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("LCSC answered {}", response.status()));
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("LCSC did not answer with its product record: {e}"))?;
    if body.get("code").and_then(serde_json::Value::as_i64) != Some(200) {
        return Err(format!(
            "LCSC did not answer with its product record: {}",
            body.get("msg").unwrap_or(&serde_json::Value::Null)
        ));
    }
    let Some(result) = body.get("result").filter(|r| !r.is_null()) else {
        return Ok(LcscLookup::NoSuchPart);
    };
    let text = |key: &str| {
        result
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let mpn = text("productModel");
    if mpn.is_empty() {
        return Err("LCSC's record names no manufacturer part number".to_string());
    }
    Ok(LcscLookup::Found(LcscRecord {
        code: code.to_string(),
        mpn,
        maker: text("brandNameEn"),
        package: text("encapStandard"),
        title: text("productNameEn"),
    }))
}

/// Read JLC's catalogue entry for one number: a record, or that it has none.
///
/// # Errors
/// When JLC cannot be reached, or answers with something that is not its
/// catalogue.
pub async fn fetch_catalogue(
    client: &reqwest::Client,
    endpoint: &str,
    code: &str,
) -> Result<LcscLookup, String> {
    let response = client
        .post(endpoint)
        .header("Origin", "https://jlcpcb.com")
        .header("Referer", "https://jlcpcb.com/parts")
        .json(&serde_json::json!({
            "currentPage": 1,
            "pageSize": 10,
            "keyword": code,
            "searchType": 2,
        }))
        .send()
        .await
        .map_err(|e| format!("JLC could not be reached: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("JLC answered {}", response.status()));
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("JLC did not answer with its catalogue: {e}"))?;
    if body.get("code").and_then(serde_json::Value::as_i64) != Some(200) {
        return Err(format!(
            "JLC did not answer with its catalogue: {}",
            body.get("message").unwrap_or(&serde_json::Value::Null)
        ));
    }
    let list = body
        .pointer("/data/componentPageInfo/list")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let Some(entry) = list
        .iter()
        .find(|e| e.get("componentCode").and_then(serde_json::Value::as_str) == Some(code))
    else {
        return Ok(LcscLookup::NoSuchPart);
    };
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let mpn = text("componentModelEn");
    if mpn.is_empty() {
        return Err("JLC's entry names no manufacturer part number".to_string());
    }
    let title = [text("componentTypeEn"), text("describe")]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Ok(LcscLookup::Found(LcscRecord {
        code: code.to_string(),
        mpn,
        maker: text("componentBrandEn"),
        package: text("componentSpecificationEn"),
        title,
    }))
}

/// LCSC's records, kept in a directory and asked for when missing or old.
#[derive(Debug)]
pub struct ProductRecords {
    dir: PathBuf,
    endpoint: String,
    catalogue: String,
    last_request: Mutex<Option<Instant>>,
}

impl ProductRecords {
    /// Records kept in `~/.synth/lcsc_products`, asked of LCSC and JLC, or of
    /// `SYNTH_LCSC_PRODUCT_ENDPOINT` and `SYNTH_JLC_CATALOGUE_ENDPOINT` when
    /// they are set.
    #[must_use]
    pub fn default_location() -> Self {
        let dir = dirs_next::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".synth")
            .join("lcsc_products");
        let endpoint = std::env::var("SYNTH_LCSC_PRODUCT_ENDPOINT")
            .unwrap_or_else(|_| DEFAULT_PRODUCT_ENDPOINT.to_string());
        let catalogue = std::env::var("SYNTH_JLC_CATALOGUE_ENDPOINT")
            .unwrap_or_else(|_| DEFAULT_CATALOGUE_ENDPOINT.to_string());
        Self::new(dir, endpoint, catalogue)
    }

    #[must_use]
    pub fn new(dir: PathBuf, endpoint: impl Into<String>, catalogue: impl Into<String>) -> Self {
        Self {
            dir,
            endpoint: endpoint.into(),
            catalogue: catalogue.into(),
            last_request: Mutex::new(None),
        }
    }

    fn kept_path(&self, code: &str) -> PathBuf {
        self.dir.join(format!("{code}.json"))
    }

    fn kept(&self, code: &str) -> Option<LcscLookup> {
        let kept: Kept = serde_json::from_slice(&std::fs::read(self.kept_path(code)).ok()?).ok()?;
        if Utc::now() - kept.fetched_at > chrono::Duration::days(MAX_AGE_DAYS) {
            return None;
        }
        Some(
            kept.record
                .map_or(LcscLookup::NoSuchPart, LcscLookup::Found),
        )
    }

    fn keep(&self, code: &str, lookup: &LcscLookup) {
        let kept = Kept {
            fetched_at: Utc::now(),
            record: match lookup {
                LcscLookup::Found(record) => Some(record.clone()),
                LcscLookup::NoSuchPart => None,
            },
        };
        // A record that cannot be kept is asked for again next time; the
        // answer itself is not lost.
        if std::fs::create_dir_all(&self.dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec_pretty(&kept)
        {
            let _ = write_whole(&self.kept_path(code), &bytes);
        }
    }

    /// LCSC's answer for `code`: kept, or asked for now.
    ///
    /// Blocking. The request runs on a thread of its own, so this may be
    /// called from inside an async runtime as well as outside one.
    ///
    /// # Errors
    /// Why LCSC's answer is not known: `code` is not an LCSC number, or LCSC
    /// could not be asked.
    pub fn lookup(&self, code: &str) -> Result<LcscLookup, String> {
        let code = code.trim();
        if !is_lcsc_number(code) {
            return Err(format!(
                "`{code}` is not an LCSC part number (C and digits)"
            ));
        }
        if let Some(kept) = self.kept(code) {
            return Ok(kept);
        }
        {
            let mut last = self
                .last_request
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = *last {
                std::thread::sleep(SPACING.saturating_sub(at.elapsed()));
            }
            *last = Some(Instant::now());
        }
        let (endpoint, catalogue, owned) = (
            self.endpoint.clone(),
            self.catalogue.clone(),
            code.to_string(),
        );
        let answer = std::thread::spawn(move || -> Result<LcscLookup, String> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("could not start a runtime: {e}"))?;
            runtime.block_on(async {
                let client = reqwest::Client::builder()
                    .user_agent(BROWSER_AGENT)
                    .timeout(TIMEOUT)
                    .build()
                    .map_err(|e| format!("could not build an HTTP client: {e}"))?;
                match fetch_product(&client, &endpoint, &owned).await? {
                    LcscLookup::NoSuchPart => fetch_catalogue(&client, &catalogue, &owned).await,
                    found @ LcscLookup::Found(_) => Ok(found),
                }
            })
        })
        .join()
        .map_err(|_| "the request to LCSC stopped unexpectedly".to_string())??;
        self.keep(code, &answer);
        Ok(answer)
    }
}

/// Write through a temporary file and rename, so a reader never sees half.
fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lcsc_numbers_are_asked_for() {
        assert!(is_lcsc_number("C7227"));
        for code in ["", "C", "7227", "c7227", "C72a7", "C1&x=1", "C1/../2"] {
            assert!(!is_lcsc_number(code), "{code}");
        }
        let records = ProductRecords::new(
            PathBuf::from("/nonexistent"),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        );
        assert!(
            records
                .lookup("C1&x=1")
                .unwrap_err()
                .contains("not an LCSC part number")
        );
    }
}

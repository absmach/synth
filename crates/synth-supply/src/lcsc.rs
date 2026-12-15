// SPDX-License-Identifier: Apache-2.0

//! LCSC distributor API adapter.
//!
//! One endpoint serves both of synth's questions, and they must not be
//! conflated:
//!
//! - [`Distributor::query`] is an *identity* lookup: "what does LCSC
//!   sell under this exact number?" It keeps the strict
//!   exact-match-or-error contract the supply cache relies on.
//! - [`LcscDistributor::search`] is a *keyword* search: "SAMD21",
//!   "32.768 crystal", "micro usb" — it returns every candidate the
//!   catalogue matches, for a human/agent to choose from. The old
//!   web-search tool fed keywords into `query`, so every multi-hit
//!   search died as `AmbiguousMatch` and only exact C-numbers could
//!   ever succeed.

use crate::distributor::Distributor;
use crate::types::{
    AssemblyEligibility, LifecycleStatus, PartCandidate, PriceTier, PurchaseConstraints,
    StockStatus, SupplyError, SupplyStatus, normalize_part_number,
};
use async_trait::async_trait;
use chrono::Utc;
use reqwest::Client;
use serde::Deserialize;

pub const DEFAULT_LCSC_ENDPOINT: &str =
    "https://jlcpcb.com/api/overseas-pcb-order/v1/shoppingCart/smtGood/selectSmtComponentList/v2";

/// LCSC's catalogue sits behind a CDN that turns away unrecognised
/// agents (the same constraint `product.rs` documents for the product
/// endpoint), so searches go out with a browser agent string.
const BROWSER_AGENT: &str = concat!(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
    "(KHTML, like Gecko) Chrome/120.0 Safari/537.36"
);

/// LCSC client.
#[derive(Debug, Clone)]
pub struct LcscDistributor {
    client: Client,
    endpoint: String,
}

impl LcscDistributor {
    #[must_use]
    pub fn new() -> Self {
        Self::with_endpoint(DEFAULT_LCSC_ENDPOINT)
    }

    #[must_use]
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            client: Client::builder()
                .user_agent(BROWSER_AGENT)
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .unwrap_or_default(),
            endpoint: endpoint.into(),
        }
    }

    /// Keyword-search the JLCPCB/LCSC catalogue. Returns up to `limit`
    /// candidates (clamped to 1..=100) in catalogue order; an empty
    /// list means the catalogue matched nothing, which is a successful
    /// answer, not an error.
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<PartCandidate>, SupplyError> {
        let keyword = query.trim();
        if keyword.is_empty() {
            return Ok(Vec::new());
        }
        let products = self.fetch_products(keyword, limit.clamp(1, 100)).await?;
        Ok(products.iter().map(to_candidate).collect())
    }

    async fn fetch_products(
        &self,
        keyword: &str,
        page_size: usize,
    ) -> Result<Vec<LcscProduct>, SupplyError> {
        let resp = if self.endpoint.contains("/search") {
            let url = format!("{}?keyword={}", self.endpoint, urlencoding::encode(keyword));
            self.client.get(&url).send().await?
        } else {
            self.client
                .post(&self.endpoint)
                .header("Origin", "https://jlcpcb.com")
                .header("Referer", "https://jlcpcb.com/parts/basic_parts")
                .json(&serde_json::json!({
                    "currentPage": 1,
                    "pageSize": page_size,
                    "keyword": keyword,
                    "componentLibraryType": null,
                    "preferredComponentFlag": null,
                    "stockFlag": null,
                    "stockSort": null,
                    "firstSortName": null,
                    "secondSortName": null,
                    "componentBrand": null,
                    "componentSpecification": null,
                    "componentAttributes": [],
                    "searchSource": "search"
                }))
                .send()
                .await?
        };

        if !resp.status().is_success() {
            return Err(SupplyError::ProviderUnavailable {
                distributor: "LCSC".to_string(),
                reason: format!("HTTP {}", resp.status()),
            });
        }

        let data: LcscResponse = resp.json().await?;
        if data.code != Some(200) {
            return Err(SupplyError::ProviderUnavailable {
                distributor: "LCSC".to_string(),
                reason: format!("API returned code {:?}", data.code),
            });
        }

        Ok(data
            .data
            .and_then(|d| d.component_page_info)
            .and_then(|p| p.list)
            .or_else(|| data.result.and_then(|r| r.product_list))
            .unwrap_or_default())
    }
}

impl Default for LcscDistributor {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Deserialize)]
struct LcscResponse {
    code: Option<i32>,
    result: Option<LcscResult>,
    data: Option<LcscData>,
}

#[derive(Debug, Deserialize)]
struct LcscData {
    #[serde(rename = "componentPageInfo")]
    component_page_info: Option<LcscPage>,
}

#[derive(Debug, Deserialize)]
struct LcscPage {
    list: Option<Vec<LcscProduct>>,
}

#[derive(Debug, Deserialize)]
struct LcscResult {
    #[serde(rename = "productList")]
    product_list: Option<Vec<LcscProduct>>,
}

#[derive(Debug, Deserialize)]
struct LcscProduct {
    #[serde(rename = "productCode", alias = "componentCode")]
    product_code: Option<String>,
    #[serde(rename = "stockNumber", alias = "stockCount")]
    stock_number: Option<u64>,
    #[serde(rename = "minBuyNumber", alias = "minPurchaseNum")]
    min_buy_number: Option<u32>,
    #[serde(rename = "orderMultiple", alias = "leastPatchNumber")]
    order_multiple: Option<u32>,
    #[serde(rename = "productStatus")]
    product_status: Option<String>,
    #[serde(rename = "productPriceList", alias = "componentPrices")]
    product_price_list: Option<Vec<LcscPrice>>,
    #[serde(rename = "componentModelEn")]
    model_en: Option<String>,
    #[serde(rename = "componentModelHigh")]
    model_high: Option<String>,
    #[serde(rename = "componentBrandEn")]
    brand_en: Option<String>,
    #[serde(rename = "componentSpecificationEn")]
    specification_en: Option<String>,
    #[serde(rename = "describe")]
    describe: Option<String>,
    #[serde(rename = "componentTypeEn")]
    type_en: Option<String>,
    #[serde(rename = "firstSortName")]
    first_sort_name: Option<String>,
    #[serde(rename = "secondSortName")]
    second_sort_name: Option<String>,
    #[serde(rename = "componentLibraryType")]
    library_type: Option<String>,
    #[serde(rename = "preferredComponentFlag")]
    preferred_flag: Option<bool>,
    #[serde(rename = "dataManualUrl")]
    datasheet_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LcscPrice {
    #[serde(rename = "productPrice")]
    product_price: Option<f64>,
    #[serde(rename = "startNumber", alias = "qFrom")]
    minimum_quantity: Option<u32>,
    #[serde(rename = "endNumber", alias = "qTo")]
    maximum_quantity: Option<i64>,
}

/// Strip the `<span class='lucene_highlight_class'>…</span>` markup the
/// catalogue wraps matched text in (`componentModelHigh`).
fn strip_highlight(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

fn cleaned(value: Option<&String>) -> Option<String> {
    value.map(|v| strip_highlight(v)).filter(|v| !v.is_empty())
}

/// JLC's `componentLibraryType` vocabulary (`base`/`expand` in the
/// live catalogue) plus the pcbparts spellings, normalized to
/// `basic`/`preferred`/`extended`.
fn library_type(product: &LcscProduct) -> Option<String> {
    let raw = product.library_type.as_deref().unwrap_or("").to_lowercase();
    let mapped = match raw.as_str() {
        "base" | "basic" => Some("basic".to_string()),
        "preferred" => Some("preferred".to_string()),
        "expand" | "expanded" | "extended" => Some("extended".to_string()),
        _ => None,
    };
    mapped.or_else(|| {
        product
            .preferred_flag
            .filter(|p| *p)
            .map(|_| "preferred".to_string())
    })
}

fn to_candidate(product: &LcscProduct) -> PartCandidate {
    let mut candidate = PartCandidate::new("JLCPCB");
    candidate.lcsc_pn = cleaned(product.product_code.as_ref());
    candidate.mpn =
        cleaned(product.model_en.as_ref()).or_else(|| cleaned(product.model_high.as_ref()));
    candidate.manufacturer = cleaned(product.brand_en.as_ref());
    candidate.package = cleaned(product.specification_en.as_ref());
    let description = [
        cleaned(product.type_en.as_ref()),
        cleaned(product.describe.as_ref()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    candidate.description = (!description.is_empty()).then_some(description);
    candidate.category = cleaned(product.first_sort_name.as_ref());
    candidate.subcategory = cleaned(product.second_sort_name.as_ref());
    candidate.stock_qty = product.stock_number;
    candidate.in_stock = product.stock_number.is_some_and(|q| q > 0);
    candidate.moq = product.min_buy_number;
    candidate.order_multiple = product.order_multiple;
    candidate.library_type = library_type(product);
    candidate.preferred = product.preferred_flag.unwrap_or(false)
        || candidate.library_type.as_deref() == Some("preferred");
    candidate.datasheet_url = cleaned(product.datasheet_url.as_ref());
    candidate.price_tiers = product
        .product_price_list
        .as_ref()
        .map_or_default(|prices| {
            prices
                .iter()
                .filter_map(|price| {
                    price.product_price.map(|unit_price_usd| PriceTier {
                        minimum_quantity: price
                            .minimum_quantity
                            .unwrap_or_else(|| product.min_buy_number.unwrap_or(1).max(1)),
                        maximum_quantity: price
                            .maximum_quantity
                            .and_then(|value| u32::try_from(value).ok()),
                        unit_price_usd,
                    })
                })
                .collect::<Vec<_>>()
        });
    candidate.unit_price_usd = candidate
        .price_tiers
        .first()
        .map(|tier| tier.unit_price_usd);
    let status_str = product.product_status.as_deref().unwrap_or("");
    candidate.lifecycle = match status_str.to_lowercase().as_str() {
        "discontinued" | "obsolete" | "eol" => LifecycleStatus::Obsolete,
        "not recommended" | "nrnd" => LifecycleStatus::Nrnd,
        "active" | "available" => LifecycleStatus::Active,
        _ => LifecycleStatus::Unknown,
    };
    candidate
}

#[async_trait]
impl Distributor for LcscDistributor {
    fn name(&self) -> &'static str {
        "LCSC"
    }

    async fn query(&self, part_number: &str) -> Result<Option<SupplyStatus>, SupplyError> {
        let pn = normalize_part_number(part_number);
        if pn.is_empty() {
            return Ok(None);
        }

        let products = self.fetch_products(&pn, 30).await?;
        if products.is_empty() {
            return Err(SupplyError::NoExactMatch {
                distributor: "LCSC".to_string(),
                part_number: pn,
            });
        }

        // A search result is not an identity match. Never silently select the
        // first candidate; unresolved candidates must be reviewed explicitly.
        // A match is an exact LCSC code or an exact manufacturer part number
        // (case-insensitive, separators kept: `ATSAMD21G18A` must not be
        // confused with a sibling suffix variant it merely prefixes).
        let exact: Vec<&LcscProduct> = products
            .iter()
            .filter(|p| {
                p.product_code
                    .as_deref()
                    .is_some_and(|code| code.eq_ignore_ascii_case(&pn))
                    || cleaned(p.model_en.as_ref())
                        .or_else(|| cleaned(p.model_high.as_ref()))
                        .is_some_and(|model| normalize_part_number(&model) == pn)
            })
            .collect();
        let product = match exact.as_slice() {
            [only] => *only,
            [] if products.len() > 1 => {
                return Err(SupplyError::AmbiguousMatch {
                    distributor: "LCSC".to_string(),
                    part_number: pn,
                    candidate_count: products.len(),
                });
            }
            [] => {
                return Err(SupplyError::NoExactMatch {
                    distributor: "LCSC".to_string(),
                    part_number: pn,
                });
            }
            _ => {
                return Err(SupplyError::AmbiguousMatch {
                    distributor: "LCSC".to_string(),
                    part_number: pn,
                    candidate_count: exact.len(),
                });
            }
        };

        let candidate = to_candidate(product);
        Ok(Some(SupplyStatus {
            part_number: candidate.lcsc_pn.clone().unwrap_or_else(|| pn.clone()),
            distributor: "LCSC".to_string(),
            in_stock: candidate.in_stock,
            stock_qty: candidate.stock_qty.unwrap_or(0),
            stock_status: match candidate.stock_qty {
                Some(q) if q > 0 => StockStatus::InStock,
                Some(_) => StockStatus::OutOfStock,
                None => StockStatus::Unknown,
            },
            assembly_eligibility: AssemblyEligibility::Unknown,
            moq: candidate.moq.unwrap_or(0),
            purchase: PurchaseConstraints {
                moq: candidate.moq,
                order_multiple: candidate.order_multiple,
                price_tiers: candidate.price_tiers.clone(),
            },
            unit_price_usd: candidate.unit_price_usd,
            lifecycle: candidate.lifecycle,
            fetched_at: Utc::now().to_rfc3339(),
            snapshot_id: None,
        }))
    }
}

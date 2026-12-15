// SPDX-License-Identifier: Apache-2.0

//! Data types for supply-chain stock, pricing, and lifecycle queries.

use chrono::Utc;
use serde::{Deserialize, Serialize};

// serde's `skip_serializing_if` signature is `fn(&T) -> bool`.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

/// Canonicalize a supplier part number for cache keys and request
/// de-duplication. Provider product codes are case-insensitive in this layer.
#[must_use]
pub fn normalize_part_number(value: &str) -> String {
    value.trim().to_ascii_uppercase()
}

#[must_use]
pub fn looks_like_lcsc_part_number(value: &str) -> bool {
    let normalized = normalize_part_number(value);
    let digits = normalized.strip_prefix('C').unwrap_or("");
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// Component manufacturing lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStatus {
    #[default]
    Active,
    /// Not Recommended for New Designs
    Nrnd,
    /// End-of-Life / Discontinued
    Obsolete,
    Unknown,
}

/// Whether the provider explicitly reported an inventory quantity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StockStatus {
    InStock,
    OutOfStock,
    #[default]
    Unknown,
}

/// Whether a provider has confirmed that the part can be assembled by the
/// selected manufacturing service. Inventory alone does not establish this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AssemblyEligibility {
    Eligible,
    Ineligible,
    #[default]
    Unknown,
}

/// One quantity price break supplied by a distributor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PriceTier {
    pub minimum_quantity: u32,
    #[serde(default)]
    pub maximum_quantity: Option<u32>,
    pub unit_price_usd: f64,
}

/// Purchasing constraints that must be known before calculating a purchase.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PurchaseConstraints {
    #[serde(default)]
    pub moq: Option<u32>,
    #[serde(default)]
    pub order_multiple: Option<u32>,
    #[serde(default)]
    pub price_tiers: Vec<PriceTier>,
}

impl LifecycleStatus {
    #[must_use]
    pub fn is_problematic(self) -> bool {
        matches!(self, Self::Nrnd | Self::Obsolete)
    }
}

/// Consolidated supply status for a part from a specific distributor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SupplyStatus {
    /// Part number queried (LCSC PN or MPN).
    pub part_number: String,
    /// Distributor name (e.g. `"LCSC"`, `"Nexar"`, `"Mouser"`, `"DigiKey"`).
    pub distributor: String,
    /// True if available stock quantity > 0.
    pub in_stock: bool,
    /// Total available stock quantity.
    pub stock_qty: u64,
    /// Explicit inventory confidence. `stock_qty == 0` is not sufficient to
    /// distinguish confirmed zero stock from an omitted provider field.
    #[serde(default)]
    pub stock_status: StockStatus,
    /// Assembly eligibility is deliberately independent from distributor stock.
    #[serde(default)]
    pub assembly_eligibility: AssemblyEligibility,
    /// Minimum order quantity.
    pub moq: u32,
    /// Quantity constraints and all known price breaks.
    #[serde(default)]
    pub purchase: PurchaseConstraints,
    /// Unit price in USD at minimum order quantity (if available).
    #[serde(default)]
    pub unit_price_usd: Option<f64>,
    /// Component lifecycle status.
    pub lifecycle: LifecycleStatus,
    /// Timestamp when this record was fetched or cached (ISO-8601).
    pub fetched_at: String,
    /// Provider snapshot identity, when the result came from an imported or
    /// atomically persisted catalog snapshot.
    #[serde(default)]
    pub snapshot_id: Option<String>,
}

/// One candidate part from a keyword search (as opposed to
/// [`SupplyStatus`], which is an exact identity match). Keyword search
/// is how an agent asks "32.768 crystal" or "SAMD21" and gets a list to
/// choose from; every field except `distributor` may be absent when the
/// provider does not report it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartCandidate {
    /// Provider that reported the candidate (`"JLCPCB"`, `"LCSC"`,
    /// `"Mouser (via pcbparts)"`, …).
    pub distributor: String,
    /// Every source that reported this candidate, filled by whoever
    /// merges results from several providers. A single-provider search
    /// sets it to `[distributor]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// LCSC/JLCPCB part number (`C…`), when the provider sells by one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lcsc_pn: Option<String>,
    /// Manufacturer part number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Package/footprint as the provider spells it (e.g. `QFN-32`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcategory: Option<String>,
    /// Reported stock quantity; `None` when the provider omits it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_qty: Option<u64>,
    pub in_stock: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_multiple: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub price_tiers: Vec<PriceTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_price_usd: Option<f64>,
    /// JLCPCB assembly library class: `basic`, `preferred` or
    /// `extended` (extended parts carry a per-type loading fee).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_type: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preferred: bool,
    /// Datasheet URL, when the provider reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasheet_url: Option<String>,
    /// Provider-specific parametric specs, when reported (pcbparts
    /// `specs` map). Kept verbatim — synth does not interpret them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specs: Option<serde_json::Value>,
    pub lifecycle: LifecycleStatus,
    /// Timestamp when this record was fetched (ISO-8601).
    pub fetched_at: String,
}

impl PartCandidate {
    /// Build a candidate from a distributor name; every other field
    /// starts empty/`None` for the caller to fill.
    #[must_use]
    pub fn new(distributor: impl Into<String>) -> Self {
        let distributor = distributor.into();
        Self {
            sources: vec![distributor.clone()],
            distributor,
            lcsc_pn: None,
            mpn: None,
            manufacturer: None,
            package: None,
            description: None,
            category: None,
            subcategory: None,
            stock_qty: None,
            in_stock: false,
            moq: None,
            order_multiple: None,
            price_tiers: Vec::new(),
            unit_price_usd: None,
            library_type: None,
            preferred: false,
            datasheet_url: None,
            specs: None,
            lifecycle: LifecycleStatus::Unknown,
            fetched_at: Utc::now().to_rfc3339(),
        }
    }

    /// The exact-match supply view of this candidate, for callers that
    /// work in [`SupplyStatus`] terms. `part_number` prefers the LCSC
    /// number and falls back to the MPN.
    #[must_use]
    pub fn to_supply_status(&self) -> SupplyStatus {
        SupplyStatus {
            part_number: self
                .lcsc_pn
                .clone()
                .or_else(|| self.mpn.clone())
                .unwrap_or_default(),
            distributor: self.distributor.clone(),
            in_stock: self.in_stock,
            stock_qty: self.stock_qty.unwrap_or(0),
            stock_status: match self.stock_qty {
                Some(q) if q > 0 => StockStatus::InStock,
                Some(_) => StockStatus::OutOfStock,
                None => StockStatus::Unknown,
            },
            assembly_eligibility: AssemblyEligibility::Unknown,
            moq: self.moq.unwrap_or(0),
            purchase: PurchaseConstraints {
                moq: self.moq,
                order_multiple: self.order_multiple,
                price_tiers: self.price_tiers.clone(),
            },
            unit_price_usd: self.unit_price_usd,
            lifecycle: self.lifecycle,
            fetched_at: self.fetched_at.clone(),
            snapshot_id: None,
        }
    }
}

/// Request payload item when querying supply for a design's BOM.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BomQueryEntry {
    /// Component reference designator (e.g. `"U1"`, `"C5"`).
    pub ref_des: String,
    /// Synth registry Part ID (e.g. `"rp2350"`).
    pub part_id: String,
    /// Manufacturer Part Number (e.g. `"RP2350A"`).
    #[serde(default)]
    pub mpn: Option<String>,
    /// LCSC part number (e.g. `"C14663"`).
    #[serde(default)]
    pub lcsc_pn: Option<String>,
}

/// Error type returned by supply-chain queries.
#[derive(Debug, thiserror::Error)]
pub enum SupplyError {
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Database cache error: {0}")]
    Cache(#[from] rusqlite::Error),

    #[error("JSON parsing error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{distributor} provider unavailable: {reason}")]
    ProviderUnavailable { distributor: String, reason: String },

    #[error("no exact {distributor} part matched `{part_number}`")]
    NoExactMatch {
        distributor: String,
        part_number: String,
    },

    #[error("ambiguous {distributor} search for `{part_number}` ({candidate_count} candidates)")]
    AmbiguousMatch {
        distributor: String,
        part_number: String,
        candidate_count: usize,
    },

    #[error("invalid part number `{0}`")]
    InvalidPartNumber(String),

    #[error("No distributor configured or part number empty")]
    InvalidQuery,
}

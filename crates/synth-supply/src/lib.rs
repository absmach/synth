// SPDX-License-Identifier: Apache-2.0

//! Live supply-chain query engine for Synth EDA.
//!
//! Provides stock, pricing, and lifecycle queries across LCSC and Nexar APIs,
//! with SQLite local caching and environment configuration.

#![forbid(unsafe_code)]

pub mod cache;
pub mod distributor;
pub mod lcsc;
pub mod nexar;
pub mod pcbparts;
pub mod product;
pub mod query;
pub mod types;

pub use cache::{SupplyCache, env_or_dotenv};
pub use distributor::Distributor;
pub use lcsc::LcscDistributor;
pub use nexar::NexarDistributor;
pub use pcbparts::PcbpartsClient;
pub use product::ProductRecords;
pub use query::SupplyEngine;
pub use types::{
    AssemblyEligibility, BomQueryEntry, LifecycleStatus, PartCandidate, PriceTier,
    PurchaseConstraints, StockStatus, SupplyError, SupplyStatus, normalize_part_number,
};

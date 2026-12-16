// SPDX-License-Identifier: Apache-2.0

//! Searchable, evidence-carrying descriptions of platform-facing parts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Part, Registry};

pub const PLATFORM_MANIFEST_SCHEMA: &str = "synth.platform-capabilities.v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformRole {
    ComputeModuleSocket,
    ProcessorSocket,
    InstalledProcessor,
    DimmSocket,
    InstalledMemory,
    ExpansionCardSlot,
    OffBoardDevice,
}

impl PlatformRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ComputeModuleSocket => "compute_module_socket",
            Self::ProcessorSocket => "processor_socket",
            Self::InstalledProcessor => "installed_processor",
            Self::DimmSocket => "dimm_socket",
            Self::InstalledMemory => "installed_memory",
            Self::ExpansionCardSlot => "expansion_card_slot",
            Self::OffBoardDevice => "off_board_device",
        }
    }
}

impl std::str::FromStr for PlatformRole {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "compute_module_socket" => Ok(Self::ComputeModuleSocket),
            "processor_socket" => Ok(Self::ProcessorSocket),
            "installed_processor" => Ok(Self::InstalledProcessor),
            "dimm_socket" => Ok(Self::DimmSocket),
            "installed_memory" => Ok(Self::InstalledMemory),
            "expansion_card_slot" => Ok(Self::ExpansionCardSlot),
            "off_board_device" => Ok(Self::OffBoardDevice),
            _ => Err(format!(
                "unknown platform role `{value}`; expected compute_module_socket, processor_socket, installed_processor, dimm_socket, installed_memory, expansion_card_slot or off_board_device"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformInterface {
    pub name: String,
    pub family: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lanes: Option<u16>,
    /// Package pin names in the part's declared pin-to-pad map. These are
    /// package pins (for example `p22`), never implicit aliases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<String>,
    /// Datasheet signal name to package pin mapping for this interface.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<PlatformSignal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformSignal {
    pub signal: String,
    pub pin: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformPart {
    #[serde(default)]
    pub roles: Vec<PlatformRole>,
    #[serde(default)]
    pub families: Vec<String>,
    /// The named physical package or mating format, such as `AM5` or
    /// `DF40C-100DS-0.4V(51)`. The exact MPN remains on [`Part`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_count: Option<u16>,
    /// Region reserved by the mating platform part, relative to this
    /// footprint's origin. `None` is an evidence gap, not zero clearance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mating_keepout: Option<PlatformKeepout>,
    /// Connector contact ratings taken from the source specification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_current_max_ma: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_voltage_max_v: Option<f64>,
    #[serde(default)]
    pub interfaces: Vec<PlatformInterface>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformKeepout {
    pub width_mm: f64,
    pub height_mm: f64,
    pub offset_x_mm: f64,
    pub offset_y_mm: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    Unverified,
    Reviewed,
    DatasheetBacked,
}

impl EvidenceLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Reviewed => "reviewed",
            Self::DatasheetBacked => "datasheet_backed",
        }
    }
}

impl std::str::FromStr for EvidenceLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "unverified" => Ok(Self::Unverified),
            "reviewed" => Ok(Self::Reviewed),
            "datasheet_backed" => Ok(Self::DatasheetBacked),
            _ => Err(format!(
                "unknown evidence level `{value}`; expected unverified, reviewed or datasheet_backed"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlatformQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<PlatformRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_lanes: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_mm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_evidence: Option<EvidenceLevel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformCapabilityMatch {
    pub id: String,
    pub revision: u32,
    pub kind: String,
    pub manufacturer: Option<String>,
    pub mpn: Option<String>,
    pub lifecycle: crate::Lifecycle,
    pub footprint: Option<String>,
    pub platform: PlatformPart,
    pub evidence_level: EvidenceLevel,
    pub evidence_gaps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGap {
    pub code: String,
    pub message: String,
    pub remediation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates_below_evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlatformCapabilityManifest {
    pub schema_version: String,
    /// Digest of exactly the query and matches in this response. It does not
    /// include registry paths, files outside the result set, or other users'
    /// private overlays.
    pub digest: String,
    pub query: PlatformQuery,
    pub status: String,
    pub total_matches: usize,
    pub matches: Vec<PlatformCapabilityMatch>,
    pub gaps: Vec<CapabilityGap>,
}

pub fn evidence_level(part: &Part) -> EvidenceLevel {
    let Some(provenance) = part.provenance.as_ref() else {
        return EvidenceLevel::Unverified;
    };
    if provenance.reviewed_by.as_deref().is_none_or(str::is_empty)
        || provenance.reviewed_at.as_deref().is_none_or(str::is_empty)
    {
        EvidenceLevel::Unverified
    } else if provenance
        .datasheet_url
        .as_deref()
        .is_some_and(|s| !s.is_empty())
        && provenance
            .datasheet_revision
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        && provenance.license.as_deref().is_some_and(|s| !s.is_empty())
    {
        EvidenceLevel::DatasheetBacked
    } else {
        EvidenceLevel::Reviewed
    }
}

fn evidence_gaps(part: &Part) -> Vec<String> {
    let mut gaps = Vec::new();
    if part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.manufacturer.as_deref())
        .is_none_or(str::is_empty)
    {
        gaps.push("manufacturer is not recorded".to_string());
    }
    if part.mpn.as_deref().is_none_or(str::is_empty) {
        gaps.push("exact orderable MPN is not recorded".to_string());
    }
    if part.pins.is_empty() {
        gaps.push("pin-to-pad map is missing".to_string());
    }
    if part.kicad_footprint.as_deref().is_none_or(str::is_empty) {
        gaps.push("footprint is not recorded".to_string());
    }
    if part.operating_conditions.is_none() {
        gaps.push("electrical ratings are not recorded".to_string());
    }
    if part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.platform.as_ref())
        .is_some_and(|platform| {
            platform.package.is_none()
                || platform.contact_current_max_ma.is_none()
                || platform.contact_voltage_max_v.is_none()
        })
    {
        gaps.push("mating package or contact ratings are incomplete".to_string());
    }
    if part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.platform.as_ref())
        .is_some_and(|platform| platform.mating_keepout.is_none())
    {
        gaps.push("mating-part keepout dimensions and offset are not recorded".to_string());
    }
    let provenance = part.provenance.as_ref();
    if provenance
        .and_then(|p| p.datasheet_url.as_deref())
        .is_none_or(str::is_empty)
    {
        gaps.push("datasheet source is not recorded".to_string());
    }
    if provenance
        .and_then(|p| p.datasheet_revision.as_deref())
        .is_none_or(str::is_empty)
    {
        gaps.push("datasheet revision is not recorded".to_string());
    }
    if provenance
        .and_then(|p| p.license.as_deref())
        .is_none_or(str::is_empty)
    {
        gaps.push("source license is not recorded".to_string());
    }
    gaps
}

/// Find parts that explicitly declare the requested platform role and
/// capabilities. Text search is never used as a substitute for metadata.
///
/// # Panics
///
/// Panics only if the JSON encoder cannot serialize the manifest fields; all
/// fields use serde-derived implementations over JSON-native values.
#[must_use]
pub fn search_platform_capabilities(
    registry: &Registry,
    query: PlatformQuery,
    limit: usize,
) -> PlatformCapabilityManifest {
    let mut candidates: Vec<&Part> = registry
        .iter()
        .filter_map(|(_, part)| matches_query(part, &query).then_some(part))
        .collect();
    candidates.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));

    let below_evidence: Vec<String> = if let Some(minimum) = query.min_evidence {
        candidates
            .iter()
            .filter(|part| evidence_level(part) < minimum)
            .map(|part| part.id.as_str().to_string())
            .collect()
    } else {
        Vec::new()
    };
    let total_matches = candidates
        .iter()
        .filter(|part| {
            query
                .min_evidence
                .is_none_or(|minimum| evidence_level(part) >= minimum)
        })
        .count();
    let matches: Vec<PlatformCapabilityMatch> = candidates
        .iter()
        .filter(|part| {
            query
                .min_evidence
                .is_none_or(|minimum| evidence_level(part) >= minimum)
        })
        .take(limit.clamp(1, 100))
        .filter_map(|part| {
            let provenance = part.provenance.as_ref()?;
            let platform = provenance.platform.as_ref()?;
            Some(PlatformCapabilityMatch {
                id: part.id.as_str().to_string(),
                revision: part.version,
                kind: part.kind.clone(),
                manufacturer: provenance.manufacturer.clone(),
                mpn: part.mpn.clone(),
                lifecycle: part.lifecycle.clone(),
                footprint: part.kicad_footprint.clone(),
                platform: platform.clone(),
                evidence_level: evidence_level(part),
                evidence_gaps: evidence_gaps(part),
            })
        })
        .collect();
    let mut gaps = Vec::new();
    if matches.is_empty() && !below_evidence.is_empty() {
        gaps.push(CapabilityGap {
            code: "PLATFORM-EVIDENCE-INSUFFICIENT".into(),
            message: "Matching registry entries do not meet the requested evidence level".into(),
            remediation: "Add reviewed provenance, a source revision and its license, then rerun registry qualification.".into(),
            candidates_below_evidence: below_evidence,
        });
    } else if matches.is_empty() {
        gaps.push(CapabilityGap {
            code: "PLATFORM-CAPABILITY-MISSING".into(),
            message: "No registry entry explicitly declares the requested platform capability".into(),
            remediation: "Add a versioned entry for the exact orderable part and cite its primary source. Do not substitute a text-search match.".into(),
            candidates_below_evidence: Vec::new(),
        });
    }
    let status = if matches.is_empty() {
        "gap"
    } else if matches.iter().any(|item| !item.evidence_gaps.is_empty()) {
        "partial"
    } else {
        "complete"
    };
    let mut manifest = PlatformCapabilityManifest {
        schema_version: PLATFORM_MANIFEST_SCHEMA.into(),
        digest: String::new(),
        query,
        status: status.into(),
        total_matches,
        matches,
        gaps,
    };
    let bytes = serde_json::to_vec(&(
        &manifest.query,
        &manifest.status,
        &manifest.matches,
        &manifest.gaps,
    ))
    .expect("platform manifest values serialize");
    manifest.digest = format!("sha256:{}", hex(&Sha256::digest(bytes)));
    manifest
}

fn matches_query(part: &Part, query: &PlatformQuery) -> bool {
    let Some(profile) = part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.platform.as_ref())
    else {
        return false;
    };
    let role_matches = query.role.is_none_or(|role| profile.roles.contains(&role));
    let family_is_platform = query.family.as_ref().is_some_and(|family| {
        profile
            .families
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(family))
    });
    let interface_matches_family = |interface: &PlatformInterface| {
        query.family.as_ref().is_none_or(|family| {
            interface.family.eq_ignore_ascii_case(family)
                || interface.name.eq_ignore_ascii_case(family)
        })
    };
    let family_matches = query.family.is_none()
        || family_is_platform
        || profile.interfaces.iter().any(interface_matches_family);
    let lanes_match = query.min_lanes.is_none_or(|minimum| {
        profile.interfaces.iter().any(|interface| {
            interface.lanes.is_some_and(|lanes| lanes >= minimum)
                && (family_is_platform || interface_matches_family(interface))
        })
    });
    let package_matches = query.package.as_ref().is_none_or(|package| {
        profile
            .package
            .as_ref()
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(package))
            || part
                .provenance
                .as_ref()
                .and_then(|provenance| provenance.package.as_ref())
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(package))
            || part
                .kicad_footprint
                .as_ref()
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(package))
    });
    let pitch_matches = query.pitch_mm.is_none_or(|pitch| {
        profile
            .pitch_mm
            .is_some_and(|actual| (actual - pitch).abs() < 0.001)
    });
    role_matches && family_matches && lanes_match && package_matches && pitch_matches
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

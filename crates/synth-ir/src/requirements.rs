// SPDX-License-Identifier: Apache-2.0

//! What a board must meet, lowered from its `requirements` block (ADR 0003).
//!
//! The IR holds the requirements as stated, in base units. Whether the
//! design meets them is judged by `synth-validate`, from evidence it has.

use serde::{Deserialize, Serialize};
use synth_diagnostics::Span;

use crate::units::{Length, Temperature, Voltage};

/// The requirements a board states. Empty lists and `None` mean the line was
/// not stated, which is different from stated and met.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Requirements {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supplies: Vec<SupplyRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambient: Option<AmbientRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<SizeRequirement>,
    /// `size fit`: the brief states that no size binds the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_fit: Option<SizeFitRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<LayersRequirement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub musts: Vec<MustRequirement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system: Vec<SystemRequirement>,
    pub source_span: Span,
}

/// Version 1 system predicates. IDs are unique within a requirements block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemRequirement {
    pub version: u32,
    pub id: String,
    pub predicate: SystemPredicate,
    pub assumed: bool,
    pub source_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SystemPredicate {
    Device {
        kind: String,
        parts: Vec<String>,
        count: u32,
    },
    Link {
        from: String,
        to: String,
    },
}

/// `supply <name> <min> to <max>`: a power source over its whole range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplyRequirement {
    pub name: String,
    pub min: Voltage,
    pub max: Voltage,
    pub assumed: bool,
    pub source_span: Span,
}

/// `ambient <min> to <max>`: the operating air temperature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AmbientRequirement {
    pub min: Temperature,
    pub max: Temperature,
    pub assumed: bool,
    pub source_span: Span,
}

/// `size <w> x <h>`: the largest board allowed, either way round. With
/// `about` it is a target: the board aims for it and may outgrow it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeRequirement {
    pub width: Length,
    pub height: Length,
    /// `size about`: a target, not a limit. A larger board is a warning.
    #[serde(default)]
    pub target: bool,
    pub assumed: bool,
    pub source_span: Span,
}

impl SizeRequirement {
    /// Whether a `w` x `h` board fits, turned either way.
    #[must_use]
    pub fn fits(&self, w: Length, h: Length) -> bool {
        let (long, short) = (self.width.max(self.height), self.width.min(self.height));
        w.max(h) <= long && w.min(h) <= short
    }
}

/// `size fit`: no case, slot or mount bounds the board, so its outline is
/// fitted to the parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SizeFitRequirement {
    pub assumed: bool,
    pub source_span: Span,
}

/// `layers <n>`: the copper layer count the board must use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayersRequirement {
    pub count: u32,
    pub assumed: bool,
    pub source_span: Span,
}

/// `must "<text>"`: a requirement Synth cannot express as a number yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MustRequirement {
    pub text: String,
    pub assumed: bool,
    pub source_span: Span,
}

impl Requirements {
    /// No lines yet, for the block at `source_span`.
    #[must_use]
    pub fn empty(source_span: Span) -> Self {
        Self {
            supplies: Vec::new(),
            ambient: None,
            size: None,
            size_fit: None,
            layers: None,
            musts: Vec::new(),
            system: Vec::new(),
            source_span,
        }
    }

    /// Lines marked `assumed`, as the keyword that starts each.
    #[must_use]
    pub fn assumed(&self) -> Vec<String> {
        let mut out = Vec::new();
        for supply in &self.supplies {
            if supply.assumed {
                out.push(format!("supply {}", supply.name));
            }
        }
        if self.ambient.as_ref().is_some_and(|a| a.assumed) {
            out.push("ambient".to_string());
        }
        if self.size.as_ref().is_some_and(|s| s.assumed)
            || self.size_fit.as_ref().is_some_and(|s| s.assumed)
        {
            out.push("size".to_string());
        }
        if self.layers.as_ref().is_some_and(|l| l.assumed) {
            out.push("layers".to_string());
        }
        for must in &self.musts {
            if must.assumed {
                out.push(format!("must \"{}\"", must.text));
            }
        }
        for req in &self.system {
            if req.assumed {
                out.push(format!("system {}", req.id));
            }
        }
        out
    }

    /// Lines a complete brief states and this one does not. A size is not
    /// one of them: without a case, slot or mount to fit, the outline is
    /// fitted to the parts, and a guessed size only drew boards to a number
    /// nobody needed.
    #[must_use]
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.supplies.is_empty() {
            out.push("supply");
        }
        if self.ambient.is_none() {
            out.push("ambient");
        }
        out
    }
}

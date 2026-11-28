//! What nothing checked: each hole a verdict lists, and whether it is argued.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoleKind {
    Survivor,
    TimedOut,
    Untested,
    Unmutated,
    Fence,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hole {
    pub kind: HoleKind,
    /// Workspace-root-relative, as cargo-mutants spells files; a cargo config
    /// outside the workspace keeps its absolute path.
    pub file: String,
    pub line: u32,
    pub name: String,
    pub argued: Option<String>,
}

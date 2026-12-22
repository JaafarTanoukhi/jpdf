//! Presentation slide overlays drawn over the temporary AI presentation tab.
//! They are never written to the PDF or saved as user marks.

use serde::{Deserialize, Serialize};

use crate::model::{NormPoint, NormRect};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OverlayKind {
    Rectangle {
        rect: NormRect,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Highlight {
        rects: Vec<NormRect>,
    },
    Note {
        point: NormPoint,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OverlayMark {
    /// 1-based natural page number.
    pub page: usize,
    #[serde(flatten)]
    pub kind: OverlayKind,
}

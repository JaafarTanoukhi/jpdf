//! Ephemeral AI annotations drawn over the PDF in a conversation's temporary
//! document view. They are never written to the PDF or saved as user marks.

use serde::{Deserialize, Serialize};

use crate::model::{NormPoint, NormRect};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OverlayKind {
    Rectangle {
        rect: NormRect,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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

impl OverlayMark {
    pub fn from_input(page: usize, rect: NormRect, label: Option<String>) -> Option<Self> {
        let rect = crate::model::clamp_to_page(rect)?;
        Some(Self {
            page,
            kind: OverlayKind::Rectangle {
                rect,
                label: label.filter(|label| !label.trim().is_empty()),
            },
        })
    }
}

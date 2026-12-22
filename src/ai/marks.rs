//! AI-created mark proposals awaiting the user's Confirm AI Marks / Discard
//! choice in the chat. They are persisted per conversation so the buttons can
//! be revisited after a restart.

use serde::{Deserialize, Serialize};

use crate::model::Annotation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiMarkStatus {
    Pending,
    Confirmed,
    Discarded,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiMarkProposalItem {
    pub document_path: String,
    pub mark: Annotation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiMarkProposal {
    pub id: String,
    /// Tool call ids from the turn that created these marks; used to place the
    /// action row under that turn's reply after reloads.
    pub call_ids: Vec<String>,
    pub status: AiMarkStatus,
    pub marks: Vec<AiMarkProposalItem>,
}

impl AiMarkProposal {
    pub fn mark_ids_for_document(&self, document_path: &str) -> Vec<String> {
        self.marks
            .iter()
            .filter(|item| item.document_path.eq_ignore_ascii_case(document_path))
            .map(|item| item.mark.id.clone())
            .collect()
    }
}

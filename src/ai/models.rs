//! Provider-neutral model catalog and selection types.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderId {
    ChatGpt,
    OpenCodeGo,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt",
            Self::OpenCodeGo => "opencode-go",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::OpenCodeGo => "OpenCode Go",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "chatgpt" => Some(Self::ChatGpt),
            "opencode-go" => Some(Self::OpenCodeGo),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    pub provider: ProviderId,
    pub model: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub provider: ProviderId,
    pub id: String,
    pub name: String,
    pub supports_tools: bool,
    pub supports_images: bool,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    /// Provider-reported reasoning effort values, in the provider's order.
    pub reasoning_efforts: Vec<String>,
}

impl ModelInfo {
    pub fn selection(&self) -> ModelSelection {
        ModelSelection {
            provider: self.provider,
            model: self.id.clone(),
        }
    }
}

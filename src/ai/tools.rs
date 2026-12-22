//! Tool definitions exposed to the model. Execution lives in the app and the
//! PDF worker; the provider layer only forwards these JSON schemas.

use std::sync::mpsc::Sender;

use serde_json::{Value, json};

use super::overlay::OverlayMark;
use super::responses::ToolResultContent;

/// Result sent back to a waiting agent worker when a tool call completes.
pub struct ToolReply {
    pub result: ToolResultContent,
    pub overlays: Vec<OverlayMark>,
}

impl ToolReply {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            result: ToolResultContent::text(text),
            overlays: Vec::new(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            result: ToolResultContent::error(message),
            overlays: Vec::new(),
        }
    }
}

pub type ToolReplySender = Sender<ToolReply>;

#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

impl ToolSpec {
    pub fn function_json(&self) -> Value {
        json!({
            "type": "function",
            "name": self.name,
            "description": self.description,
            "parameters": self.parameters,
            "strict": false,
        })
    }
}

fn doc_property() -> Value {
    json!({
        "type": "string",
        "description": "Optional title of an open PDF to inspect or navigate. Omit to use the book this conversation belongs to."
    })
}

fn page_property() -> Value {
    json!({
        "type": "integer",
        "description": "1-based page number."
    })
}

fn rect_properties() -> (Value, Value, Value, Value) {
    (
        json!({"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width, measured from the left."}),
        json!({"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height, measured from the top."}),
        json!({"type": "number", "description": "Width as a fraction (0 to 1) of the page width."}),
        json!({"type": "number", "description": "Height as a fraction (0 to 1) of the page height."}),
    )
}

/// Tool catalog for a conversation. Image rendering tools are only offered to
/// models that accept image input.
pub fn tool_specs(supports_images: bool) -> Vec<ToolSpec> {
    let (rect_x, rect_y, rect_w, rect_h) = rect_properties();
    let mut specs = vec![
        ToolSpec {
            name: "list_open_documents",
            description: "List the PDFs currently open in jpdf with their titles, page counts and current pages.",
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: "get_document_info",
            description: "Get basic information about an open PDF: title, page count, current page, and page dimensions in points.",
            parameters: json!({
                "type": "object",
                "properties": {"document": doc_property()},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "get_outline",
            description: "Read the table of contents (bookmarks/outline) of the document, if it has one.",
            parameters: json!({
                "type": "object",
                "properties": {"document": doc_property()},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "search_document",
            description: "Search the document's text for a phrase and return matching pages with short snippets. Use this to find definitions, earlier explanations or related passages.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Text to search for (case-insensitive)."},
                    "document": doc_property(),
                    "max_results": {"type": "integer", "description": "Maximum hits to return (1 to 20). Defaults to 8."}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "get_page_text",
            description: "Extract the text layer of a page. Prefer this for text-only models or when you only need wording; use render_page or render_region when layout, equations or diagrams matter.",
            parameters: json!({
                "type": "object",
                "properties": {"page": page_property(), "document": doc_property()},
                "required": ["page"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "get_selection",
            description: "Read the text the user currently has selected in the PDF viewer, with its page number.",
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: "get_marks",
            description: "List the user's highlights, sticky notes and bookmarks on a page or across the whole book.",
            parameters: json!({
                "type": "object",
                "properties": {"page": {"type": "integer", "description": "Optional 1-based page to filter by."}, "document": doc_property()},
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "navigate_to_page",
            description: "Scroll the PDF viewer to a page so the user can follow your explanation. Does not change saved reading progress.",
            parameters: json!({
                "type": "object",
                "properties": {"page": page_property(), "document": doc_property()},
                "required": ["page"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "draw_rectangle",
            description: "Draw a temporary rectangle overlay in this conversation's document view around an important equation, term or region. Overlays are not saved marks; the original PDF is untouched. Coordinates are fractions (0 to 1) of the page, top-left origin.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "page": page_property(),
                    "x": rect_x,
                    "y": rect_y,
                    "width": rect_w,
                    "height": rect_h,
                    "label": {"type": "string", "description": "Optional short label shown with the rectangle."},
                    "document": doc_property()
                },
                "required": ["page", "x", "y", "width", "height"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "highlight_text",
            description: "Temporarily highlight a text phrase on a page of the document. Coordinates and page geometry are handled by jpdf; the highlight is part of this conversation's temporary overlays, not a saved annotation.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "page": page_property(),
                    "text": {"type": "string", "description": "Exact text phrase to highlight on that page."},
                    "document": doc_property()
                },
                "required": ["page", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "add_temporary_note",
            description: "Place a temporary note card on a page in this conversation's document view. Coordinates are fractions (0 to 1) of the page, top-left origin.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "page": page_property(),
                    "x": {"type": "number", "description": "Left position as a fraction (0 to 1) of the page width."},
                    "y": {"type": "number", "description": "Top position as a fraction (0 to 1) of the page height."},
                    "text": {"type": "string", "description": "Note text (short)."},
                    "document": doc_property()
                },
                "required": ["page", "x", "y", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "clear_overlays",
            description: "Remove all temporary rectangles, highlights and notes created by the AI in this conversation.",
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
    ];
    if supports_images {
        specs.insert(
            5,
            ToolSpec {
                name: "render_page",
                description: "Render a full page as an image and return it to you. Use this when page layout, equations, diagrams or figures matter or when the text layer is garbled. You can see the returned image.",
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "page": page_property(),
                        "document": doc_property(),
                        "max_width": {"type": "integer", "description": "Optional image width in pixels (600 to 2048). Defaults to 1200."}
                    },
                    "required": ["page"],
                    "additionalProperties": false
                }),
            },
        );
        specs.insert(
            6,
            ToolSpec {
                name: "render_region",
                description: "Render a zoomed crop of a page as an image and return it to you. Coordinates are fractions (0 to 1) of the page's width and height with a top-left origin. Useful for reading a specific equation or diagram closely.",
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "page": page_property(),
                        "x": json!({"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width."}),
                        "y": json!({"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height."}),
                        "width": json!({"type": "number", "description": "Width as a fraction (0 to 1) of the page width."}),
                        "height": json!({"type": "number", "description": "Height as a fraction (0 to 1) of the page height."}),
                        "document": doc_property(),
                        "max_width": {"type": "integer", "description": "Optional crop width in pixels (600 to 2048). Defaults to 1200."}
                    },
                    "required": ["page", "x", "y", "width", "height"],
                    "additionalProperties": false
                }),
            },
        );
    }
    specs
}

pub fn system_prompt(book_title: &str, images_supported: bool) -> String {
    let image_guidance = if images_supported {
        "You can see page images: call render_page or render_region whenever layout, equations, diagrams, figures or a garbled text layer matter. Prefer looking at the page rather than guessing from extracted text alone."
    } else {
        "The selected model cannot accept images, so use get_page_text and search_document to read pages. If a page's text layer is garbled or incomplete, say so instead of guessing."
    };
    format!(
        "You are the AI reading assistant inside the jpdf PDF reader.\n\
         The user is reading \"{book_title}\". You have tools to inspect the open PDFs, read text, look at rendered pages, search the book, navigate the viewer and draw temporary overlays.\n\n\
         How to work:\n\
         - Explore the document on your own when needed: search for relevant earlier passages, inspect nearby pages, and look at equations or diagrams.\n\
         - {image_guidance}\n\
         - When walking the user through material, cite concrete page numbers and keep the explanation close to the book's wording and notation.\n\
         - Use navigate_to_page to bring the relevant page into view, draw_rectangle to frame key parts, highlight_text to point at a phrase, and add_temporary_note for a short callout. Overlays are temporary and do not modify the PDF or the user's saved marks.\n\
         - If the user attached a cropped region, it is a rectangle they drew on a page; use its page and region information and call render_region if you need a clearer or wider look.\n\
         - Be precise and concise. If something cannot be determined from the PDF, say so. Do not claim you changed the document or saved marks."
    )
}

pub const MAX_TOOL_STEPS: usize = 8;
pub const TITLE_TOOL_NAME: &str = "set_conversation_title";
pub const MAX_GENERATED_TITLE_CHARS: usize = 60;

/// First-turn-only tool that asks the model to name the conversation in the
/// same turn as its first reply.
pub fn title_tool_spec() -> ToolSpec {
    ToolSpec {
        name: TITLE_TOOL_NAME,
        description: "Set a short 3-6 word title for this conversation from the user's first request. Call this once on the first turn only, then answer the user's request.",
        parameters: json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "description": "Short 3-6 word conversation title, at most 60 characters."
                }
            },
            "required": ["title"],
            "additionalProperties": false
        }),
    }
}

/// First-turn tool instruction appended to the system prompt.
pub fn title_instruction() -> &'static str {
    "Before any other tool call or answer on this first turn, call set_conversation_title exactly once with a short 3-6 word title for this conversation based on the user's request, then answer the request normally."
}

pub fn parse_title_tool_arguments(arguments: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    sanitize_generated_title(value.get("title")?.as_str()?)
}

/// Normalize a model-supplied conversation title: one line, trimmed of quotes
/// and trailing punctuation, capped at 60 characters.
pub fn sanitize_generated_title(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = collapsed
        .trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | '“' | '”' | '‘' | '’'))
        .trim_end_matches(['.', ':', ';'])
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let title: String = cleaned.chars().take(MAX_GENERATED_TITLE_CHARS).collect();
    let title = title.trim().to_string();
    if title.is_empty() { None } else { Some(title) }
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn parses_and_sanitizes_generated_titles() {
        assert_eq!(
            parse_title_tool_arguments(r#"{"title":"  Cardiac   cycle proof. "}"#).as_deref(),
            Some("Cardiac cycle proof")
        );
        assert_eq!(
            parse_title_tool_arguments("{\"title\":\"\\\"Cell organelles\\\"\"}").as_deref(),
            Some("Cell organelles")
        );
        assert_eq!(parse_title_tool_arguments("{}"), None);
        assert_eq!(parse_title_tool_arguments("not json"), None);
        assert_eq!(parse_title_tool_arguments(r#"{"title":"   "}"#), None);
        let long = "a".repeat(120);
        let parsed = parse_title_tool_arguments(&format!(r#"{{"title":"{long}"}}"#)).unwrap();
        assert_eq!(parsed.chars().count(), MAX_GENERATED_TITLE_CHARS);
    }
}

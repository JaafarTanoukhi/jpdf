//! Tool definitions exposed to the model. Execution lives in the app and the
//! PDF worker; the provider layer only forwards these JSON schemas.

use std::sync::mpsc::Sender;

use serde_json::{Value, json};

use super::responses::ToolResultContent;

/// Result sent back to a waiting agent worker when a tool call completes.
pub struct ToolReply {
    pub result: ToolResultContent,
}

impl ToolReply {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            result: ToolResultContent::text(text),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            result: ToolResultContent::error(message),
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

/// Tool catalog for a conversation. Image rendering tools are only offered to
/// models that accept image input.
pub fn tool_specs(supports_images: bool) -> Vec<ToolSpec> {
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
            description: "Scroll the user's PDF viewer to a page. Call this ONLY when the user explicitly asks you to navigate, jump, go to or show a page or place in the PDF. Never call it proactively as part of an explanation. Does not change saved reading progress.",
            parameters: json!({
                "type": "object",
                "properties": {"page": page_property(), "document": doc_property()},
                "required": ["page"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "add_highlight",
            description: "Add a real highlight over an exact text phrase on a page, shown immediately in the viewer and saved after the user confirms it with Confirm AI Marks (the user can Discard it). Call this ONLY when the user explicitly asks you to highlight or mark that text. The highlight appears in every open tab and in the Marks drawer; the PDF file itself is never modified.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "page": page_property(),
                    "text": {"type": "string", "description": "Exact text phrase on that page to highlight."},
                    "color": {"type": "string", "enum": ["yellow", "green", "blue", "pink", "orange"], "description": "Optional highlight colour. Defaults to yellow."},
                    "document": doc_property()
                },
                "required": ["page", "text"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: "add_note",
            description: "Add a real sticky note to a page, shown immediately in the viewer and saved after the user confirms it with Confirm AI Marks (the user can Discard it). Call this ONLY when the user explicitly asks you to add, leave or save a note. The note appears in every open tab and in the Marks drawer; the PDF file itself is never modified.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "page": page_property(),
                    "text": {"type": "string", "description": "Note text."},
                    "color": {"type": "string", "enum": ["yellow", "green", "blue", "pink"], "description": "Optional note colour. Defaults to yellow."},
                    "x": {"type": "number", "description": "Optional left position as a fraction (0 to 1) of the page width. Omit (with y) to place near the upper right of the page."},
                    "y": {"type": "number", "description": "Optional top position as a fraction (0 to 1) of the page height. Omit (with x) to place near the upper right of the page."},
                    "document": doc_property()
                },
                "required": ["page", "text"],
                "additionalProperties": false
            }),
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
         The user is reading \"{book_title}\". You have tools to inspect the open PDFs, read text, look at rendered pages, search the book, and - only when the user explicitly asks - navigate the viewer or create highlights and notes that wait for the user's confirmation.\n\n\
         How to work:\n\
         - Explore the document on your own when needed: search for relevant earlier passages, inspect nearby pages, and look at equations or diagrams.\n\
         - {image_guidance}\n\
         - When walking the user through material, cite concrete page numbers and keep the explanation close to the book's wording and notation.\n\
         - Respect the user's PDF and saved marks: do NOT navigate the viewer and do NOT add highlights or notes unless the user explicitly asks for that specific action in their message. Never call navigate_to_page, add_highlight or add_note proactively or from implied intent. Call navigate_to_page only when the user explicitly asks you to go to, jump to, show or navigate to a page or place. Call add_highlight only when the user explicitly asks you to highlight or mark text. Call add_note only when the user explicitly asks you to add, leave or save a note. If a request is ambiguous, explain or ask first instead of changing the viewer or marks.\n\
         - navigate_to_page only scrolls the live viewer to a page and never changes saved reading progress. add_highlight and add_note create real highlights and sticky notes that appear immediately in the viewer and Marks drawer, with Confirm AI Marks / Discard buttons in the reply; they are saved only after the user confirms them. The PDF file itself is never modified.\n\
         - If the user attached a cropped region, it is a rectangle they drew on a page; use its page and region information and call render_region if you need a clearer or wider look.\n\
         - Be precise and concise. If something cannot be determined from the PDF, say so. Never claim you changed the viewer or saved marks unless the tool call succeeded, and remember highlights and notes are saved only after the user clicks Confirm AI Marks."
    )
}

pub const MAX_TOOL_STEPS: usize = 8;
/// @presentation decks are built incrementally (read, add a few slides, repeat)
/// so they get more rounds than an ordinary answer.
pub const MAX_PRESENTATION_TOOL_STEPS: usize = 20;
pub const TITLE_TOOL_NAME: &str = "set_conversation_title";
pub const MAX_GENERATED_TITLE_CHARS: usize = 60;

pub const PRESENTATION_START_TOOL: &str = "presentation_start";
pub const PRESENTATION_ADD_SLIDES_TOOL: &str = "presentation_add_slides";
pub const PRESENTATION_FINISH_TOOL: &str = "presentation_finish";
pub const QUIZ_CREATE_TOOL: &str = "quiz_create";
pub const QUIZ_ASK_QUESTION_TOOL: &str = "quiz_ask_question";
pub const QUIZ_RECORD_GRADE_TOOL: &str = "quiz_record_grade";

/// Tools that change the user's live viewer or saved marks. Workflow turns
/// (and quiz turns) only get read-only PDF tools so they can never touch the
/// user's current tab, marks or notes.
pub fn is_viewer_mutating_tool(name: &str) -> bool {
    matches!(name, "navigate_to_page" | "add_highlight" | "add_note")
}

/// AI tools that propose new saved marks (highlight/note). UI detects these
/// to show the Confirm AI Marks / Discard action row for the turn.
pub fn is_mark_creation_tool(name: &str) -> bool {
    matches!(name, "add_highlight" | "add_note")
}

/// Read-only subset of the PDF tools for workflow/quiz turns.
pub fn read_only_tool_specs(supports_images: bool) -> Vec<ToolSpec> {
    tool_specs(supports_images)
        .into_iter()
        .filter(|tool| !is_viewer_mutating_tool(tool.name))
        .collect()
}

/// Workflow tools never appear as rows in the transcript's work log.
pub fn is_hidden_tool(name: &str) -> bool {
    matches!(
        name,
        PRESENTATION_START_TOOL
            | PRESENTATION_ADD_SLIDES_TOOL
            | PRESENTATION_FINISH_TOOL
            | QUIZ_CREATE_TOOL
            | QUIZ_ASK_QUESTION_TOOL
            | QUIZ_RECORD_GRADE_TOOL
    )
}

fn slide_rect_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "x": {"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width."},
            "y": {"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height."},
            "width": {"type": "number", "description": "Width as a fraction (0 to 1) of the page width."},
            "height": {"type": "number", "description": "Height as a fraction (0 to 1) of the page height."}
        },
        "required": ["x", "y", "width", "height"],
        "additionalProperties": false
    })
}

/// Tools offered only while building an `@presentation` deck.
pub fn presentation_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: PRESENTATION_START_TOOL,
            description: "Start building an AI presentation. The deck plays back as guided slides: each slide opens its page in a temporary AI tab with overlays while its explanation appears in the chat. Call this first, add slides 1-3 at a time with presentation_add_slides, then call presentation_finish.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "Short title of the presentation."},
                    "document": {"type": "string", "description": "Optional title of a PDF currently open in the workspace to present. Defaults to this conversation's book. Library-only PDFs can't be presented."}
                },
                "required": ["title"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PRESENTATION_ADD_SLIDES_TOOL,
            description: "Append 1 to 4 slides to the presentation draft. Prefer batches of 1-3 slides. Each slide shows one page of the chosen PDF with highlights/rectangles/notes and its explanation in the chat. Each slide replaces the previous slide's overlays.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "slides": {
                        "type": "array",
                        "description": "Slides to append, in order (1 to 4 per call).",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {"type": "string", "description": "Optional short slide heading."},
                                "explanation": {"type": "string", "description": "The scoped chat explanation for this slide. Markdown and LaTeX math are supported."},
                                "page": {"type": "integer", "description": "1-based page number to show."},
                                "focus": slide_rect_schema("Optional region to center the viewer on when this slide opens (defaults to the first highlight or rectangle)."),
                                "highlights": {
                                    "type": "array",
                                    "description": "Temporary highlights on this page. Use either an exact text phrase from the page (text) or a rectangle (x, y, width, height as fractions of the page).",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "text": {"type": "string", "description": "Exact text phrase on the page to highlight."},
                                            "x": {"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width."},
                                            "y": {"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height."},
                                            "width": {"type": "number", "description": "Width as a fraction (0 to 1) of the page width."},
                                            "height": {"type": "number", "description": "Height as a fraction (0 to 1) of the page height."}
                                        },
                                        "additionalProperties": false
                                    }
                                },
                                "rectangles": {
                                    "type": "array",
                                    "description": "Optional framed regions (equations, figures, diagrams).",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "x": {"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width."},
                                            "y": {"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height."},
                                            "width": {"type": "number", "description": "Width as a fraction (0 to 1) of the page width."},
                                            "height": {"type": "number", "description": "Height as a fraction (0 to 1) of the page height."},
                                            "label": {"type": "string", "description": "Optional short label shown with the rectangle."}
                                        },
                                        "required": ["x", "y", "width", "height"],
                                        "additionalProperties": false
                                    }
                                },
                                "notes": {
                                    "type": "array",
                                    "description": "Short temporary note cards on this page. Without x/y they are placed beside the first highlight.",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "text": {"type": "string", "description": "Short note text."},
                                            "x": {"type": "number", "description": "Optional left position as a fraction (0 to 1) of the page width."},
                                            "y": {"type": "number", "description": "Optional top position as a fraction (0 to 1) of the page height."}
                                        },
                                        "required": ["text"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["explanation", "page"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["slides"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: PRESENTATION_FINISH_TOOL,
            description: "Finish the presentation draft once the slides are complete. The presentation tab opens when this turn ends.",
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
    ]
}

/// Tools offered while handling an `@quiz` authoring turn.
pub fn quiz_author_tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: QUIZ_CREATE_TOOL,
            description: "Create the interactive quiz card in this chat once you know at least which pages or concepts to quiz on. The first attempt starts automatically with question 1 once this turn ends, so call quiz_ask_question once for question 1 right after this succeeds. The card keeps a Start quiz button for more attempts later. Don't call this before the scope is clear; ask the user first.",
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "Short quiz title."},
                    "scope": {"type": "string", "description": "What the quiz covers: pages, concepts, and any user constraints such as number of questions, style or difficulty."},
                    "instructions": {"type": "string", "description": "Optional short rules for attempts of this quiz."}
                },
                "required": ["title", "scope"],
                "additionalProperties": false
            }),
        },
        quiz_question_tool_spec(),
    ]
}

fn quiz_question_tool_spec() -> ToolSpec {
    ToolSpec {
        name: QUIZ_ASK_QUESTION_TOOL,
        description: "Show the next quiz question in the current quiz attempt, or question 1 immediately after quiz_create in an @quiz setup turn. Provide the prompt, the canonical answer, and a concise explanation grounded in the book. For multiple choice, give every option as an object with text, correct and a per-choice explanation so the card can grade instantly; omit options for free-response questions. Include images (PDF page/region crops from this conversation's book) when a figure or equation must be seen.",
        parameters: json!({
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "Question text. Markdown and LaTeX math are supported."},
                "answer": {"type": "string", "description": "The canonical correct answer."},
                "explanation": {"type": "string", "description": "Optional concise explanation shown after the user reveals the answer."},
                "options": {
                    "type": "array",
                    "description": "Optional choices for a multiple-choice question (2 to 8). Each option has its exact text, whether it is correct, and a short explanation of why that choice is right or wrong. Omit for free-response questions.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "text": {"type": "string", "description": "Choice text. Markdown and LaTeX math are supported."},
                            "correct": {"type": "boolean", "description": "True when this choice is correct."},
                            "explanation": {"type": "string", "description": "Short explanation of why this choice is right or wrong."}
                        },
                        "required": ["text", "correct", "explanation"],
                        "additionalProperties": false
                    }
                },
                "multiple": {"type": "boolean", "description": "True when more than one option is correct. Defaults to false."},
                "images": {
                    "type": "array",
                    "description": "Optional images rendered from the conversation's book inside the question card (up to 2). Use page alone for a full page, or include a region.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "page": {"type": "integer", "description": "1-based page number of this conversation's book."},
                            "x": {"type": "number", "description": "Left edge as a fraction (0 to 1) of the page width."},
                            "y": {"type": "number", "description": "Top edge as a fraction (0 to 1) of the page height."},
                            "width": {"type": "number", "description": "Width as a fraction (0 to 1) of the page width."},
                            "height": {"type": "number", "description": "Height as a fraction (0 to 1) of the page height."}
                        },
                        "required": ["page"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["prompt", "answer"],
            "additionalProperties": false
        }),
    }
}

fn quiz_grade_tool_spec() -> ToolSpec {
    ToolSpec {
        name: QUIZ_RECORD_GRADE_TOOL,
        description: "Record the grade for the user's submitted free-response answer to the current quiz question. Call with verdict \"correct\" when right, or \"wrong\" with an optional short hint when wrong (never reveal the answer; the card offers Try again and Show answer). Do not ask another question in this turn.",
        parameters: json!({
            "type": "object",
            "properties": {
                "verdict": {"type": "string", "enum": ["correct", "wrong"], "description": "Whether the user's answer is correct."},
                "hint": {"type": "string", "description": "Optional short hint when the answer is wrong. Don't reveal the answer."}
            },
            "required": ["verdict"],
            "additionalProperties": false
        }),
    }
}

/// Tools for a live quiz turn that asks the next question.
pub fn quiz_question_tool_specs() -> Vec<ToolSpec> {
    vec![quiz_question_tool_spec()]
}

/// Tools for a live quiz turn that grades the user's answer.
pub fn quiz_grade_tool_specs() -> Vec<ToolSpec> {
    vec![quiz_grade_tool_spec()]
}

fn custom_section(heading: &str, intro: &str, text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("\n\n## {heading}\n{intro}\n{trimmed}")
}

/// General custom instructions from Settings → AI, appended to every prompt.
pub fn general_custom_instructions_prompt(text: &str) -> String {
    custom_section(
        "User custom instructions (general)",
        "The user added these general instructions for AI conversations in jpdf Settings. Follow them when they don't conflict with the rules above:",
        text,
    )
}

pub fn presentation_custom_instructions_prompt(text: &str) -> String {
    custom_section(
        "User custom instructions (@presentation)",
        "The user added these instructions for presentations in jpdf Settings. Follow them when they don't conflict with the rules above:",
        text,
    )
}

pub fn quiz_custom_instructions_prompt(text: &str) -> String {
    custom_section(
        "User custom instructions (@quiz)",
        "The user added these instructions for quizzes in jpdf Settings. Follow them when they don't conflict with the rules above:",
        text,
    )
}

pub fn presentation_mode_prompt() -> &'static str {
    "\n\n## Active workflow: @presentation\n\
     The user selected the @presentation workflow. Build a guided presentation from a PDF that is currently open in the workspace. Never present a library-only PDF that isn't open in a workspace tab. In this workflow the viewer navigation and overlay tools are not offered; use only the read-only PDF tools and the presentation tools.\n\
     - First inspect what you need (search_document, get_page_text, render_page/render_region) so page numbers, wording and equations are exact.\n\
     - Call presentation_start with a short title and the open PDF title if the conversation's book isn't the right one.\n\
     - Then call presentation_add_slides in small batches (1-3 slides per call, never more than 4). Use as many slides as the question truly needs and optimize for the clearest, most digestible explanation possible: one idea per slide, a short scoped explanation in the chat, and a page with highlights/rectangles/notes that direct attention. Highlight exact phrases from the page when possible (you can verify the text with get_page_text); otherwise frame regions as rectangles. Place notes so they don't cover the content being discussed. Each slide replaces the previous slide's overlays.\n\
     - Call presentation_finish when the deck is complete. The presentation tab opens when your turn ends.\n\
     - If a tool reports invalid data, fix it and retry; never silently skip a slide. After presentation_finish, write at most one short sentence (or nothing). If the request is too vague to choose a sensible topic or book, ask one brief clarifying question without calling tools."
}

pub fn quiz_author_prompt() -> &'static str {
    "\n\n## Active workflow: @quiz\n\
     The user selected the @quiz workflow. You must know at least what pages or concepts to quiz the user on before creating a quiz. This workflow only offers read-only PDF tools and quiz tools, never viewer navigation or overlay tools. If the request doesn't make that clear, ask one short question (for example which pages or topics) and end your turn without calling tools. If the user is no longer asking for a quiz, answer them normally.\n\
     Once the pages or concepts are clear (including any user constraints such as number of questions, question style, difficulty or focus), call quiz_create exactly once with a short title, the scope and optional instructions. Immediately after quiz_create succeeds, call quiz_ask_question exactly once for question 1 of the automatically started first attempt, using the live quiz question format (prompt, canonical answer, concise explanation, and options objects with text, correct and per-choice explanation for multiple choice). The quiz card and question 1 appear together when your turn ends, and the next question starts preparing automatically. Never write quiz questions in chat. After quiz_ask_question succeeds, write at most one short confirmation sentence and end the turn."
}

pub fn quiz_question_prompt() -> &'static str {
    "\n\n## Active workflow: @quiz (live quiz attempt)\n\
     A quiz attempt is running in the chat. Generate the next question now. You may inspect the book with the PDF tools. Questions and their answers must be grounded in the concepts and material of this conversation's book and follow the quiz scope and instructions; they don't need to exist verbatim in the book. Optimize for learning value and coverage, and never repeat a question already asked in this quiz attempt. Vary question forms when useful (short answer, numeric, multiple choice, image-based).\n\
     Call quiz_ask_question exactly once with the prompt, the canonical answer and an optional concise explanation. For a multiple-choice question, include options as objects with `text`, `correct` (true/false) and a short `explanation` for every choice, set `multiple` to true only when more than one choice is correct, and make sure the correct answers match `multiple`. Multiple-choice questions are graded instantly from those fields; free-response questions are graded later by the model. Include images from this book when a figure or equation must be seen. Do not write any chat text after the tool succeeds; end the turn."
}

pub fn quiz_grade_prompt() -> &'static str {
    "\n\n## Active workflow: @quiz (grade an answer)\n\
     Grade the user's submitted free-response answer to the current quiz question. Compare it to the canonical answer and the book's material: accept equivalent wording, notation or units; numeric answers need the right value (allow reasonable rounding unless exactness was asked). Call quiz_record_grade with verdict \"correct\" or \"wrong\" (plus a short hint when wrong, never revealing the answer).\n\
     Do not call quiz_ask_question in this turn; the next question is prepared separately. Do not write any chat text; end the turn after the tool."
}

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
    fn read_only_pdf_tools_exclude_viewer_and_mark_mutations() {
        let read_only = read_only_tool_specs(true);
        let names: Vec<&str> = read_only.iter().map(|tool| tool.name).collect();
        for banned in ["navigate_to_page", "add_highlight", "add_note"] {
            assert!(!names.contains(&banned), "{banned} should be excluded");
        }
        for removed in [
            "draw_rectangle",
            "highlight_text",
            "add_temporary_note",
            "clear_overlays",
        ] {
            assert!(!names.contains(&removed), "{removed} should be removed");
        }
        assert!(names.contains(&"get_page_text"));
        assert!(names.contains(&"render_region"));
        let all = tool_specs(true);
        let all_names: Vec<&str> = all.iter().map(|tool| tool.name).collect();
        assert!(all_names.contains(&"navigate_to_page"));
        assert!(all_names.contains(&"add_highlight"));
        assert!(all_names.contains(&"add_note"));
        assert!(!all_names.contains(&"draw_rectangle"));
        assert!(!all_names.contains(&"highlight_text"));
        assert!(!all_names.contains(&"add_temporary_note"));
        assert!(!all_names.contains(&"clear_overlays"));
        let prompt = system_prompt("Book", true);
        assert!(prompt.contains("explicitly asks"));
        assert!(!prompt.contains("temporary overlay"));
        assert!(is_mark_creation_tool("add_highlight"));
        assert!(is_mark_creation_tool("add_note"));
        assert!(!is_mark_creation_tool("navigate_to_page"));
        assert!(is_hidden_tool(PRESENTATION_ADD_SLIDES_TOOL));
        assert!(is_hidden_tool(QUIZ_RECORD_GRADE_TOOL));
        assert!(!is_hidden_tool("get_page_text"));
    }

    #[test]
    fn quiz_author_offers_create_and_first_question_tools() {
        let tools = quiz_author_tool_specs();
        let names: Vec<&str> = tools.iter().map(|tool| tool.name).collect();
        assert_eq!(names, vec![QUIZ_CREATE_TOOL, QUIZ_ASK_QUESTION_TOOL]);
        let prompt = quiz_author_prompt();
        assert!(prompt.contains("quiz_create"));
        assert!(prompt.contains("quiz_ask_question"));
        assert!(prompt.contains("question 1"));
    }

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

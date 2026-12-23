//! Workflow data for `@presentation` decks and `@quiz` attempts: transcript
//! items, persisted state and validation helpers shared by the UI, the agent
//! tools and the PDF worker.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::overlay::{OverlayKind, OverlayMark};
use super::responses::ImageAttachment;
use crate::model::{NormPoint, NormRect, clamp_to_page};

/// Local-only history items. Provider requests convert or drop them.
pub const PRESENTATION_ITEM_TYPE: &str = "jpdf_presentation";
pub const QUIZ_SETUP_ITEM_TYPE: &str = "jpdf_quiz_setup";
pub const QUIZ_ATTEMPT_ITEM_TYPE: &str = "jpdf_quiz_attempt";
pub const HIDDEN_TURN_ITEM_TYPE: &str = "jpdf_hidden_turn";
pub const HIDDEN_USER_ITEM_TYPE: &str = "jpdf_hidden_user";
/// Local marker before a mid-turn steer user item; the following normal user
/// item is still sent to the provider in chronological order, but the transcript
/// shows it above the single Working/Worked block for the turn.
pub const STEER_USER_ITEM_TYPE: &str = "jpdf_steer_user";
/// Local-only transcript marker recording that a visual tool produced images
/// for the current assistant turn. The image data stays in the preceding
/// `function_call_output`; this marker carries `call_id`, `caption` and
/// `source` so the transcript can display it without duplicating base64 data.
pub const AI_IMAGE_ITEM_TYPE: &str = "jpdf_ai_image";

pub fn is_local_workflow_item_type(item_type: Option<&str>) -> bool {
    matches!(
        item_type,
        Some(
            PRESENTATION_ITEM_TYPE
                | QUIZ_SETUP_ITEM_TYPE
                | QUIZ_ATTEMPT_ITEM_TYPE
                | HIDDEN_TURN_ITEM_TYPE
                | HIDDEN_USER_ITEM_TYPE
                | STEER_USER_ITEM_TYPE
                | AI_IMAGE_ITEM_TYPE
        )
    )
}

/// The two mention-driven AI workflows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowKind {
    Presentation,
    Quiz,
}

impl WorkflowKind {
    pub fn token(self) -> &'static str {
        match self {
            Self::Presentation => "@presentation",
            Self::Quiz => "@quiz",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Presentation => "Presentation",
            Self::Quiz => "Quiz",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Presentation => "Build a guided slide walkthrough of the PDF",
            Self::Quiz => "Start an adaptive quiz on the book",
        }
    }

    pub fn parse_token(token: &str) -> Option<Self> {
        match token {
            "@presentation" => Some(Self::Presentation),
            "@quiz" => Some(Self::Quiz),
            _ => None,
        }
    }
}

/// Persisted authoring intent for a conversation waiting on more information
/// from the user before the workflow output can be produced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PendingWorkflow {
    pub mode: WorkflowKind,
}

// ---------------------------------------------------------------------------
// Presentation deck
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresentationSlide {
    #[serde(default)]
    pub title: Option<String>,
    pub explanation: String,
    pub page: usize,
    #[serde(default)]
    pub overlays: Vec<OverlayMark>,
    #[serde(default)]
    pub focus: Option<NormPoint>,
    /// Union of the slide's highlighted/framed rectangles, used to auto-fit
    /// the presentation viewer to the region under discussion.
    #[serde(default)]
    pub fit_region: Option<NormRect>,
}

impl PresentationSlide {
    /// Region to fit when this slide is shown. Older saved slides derive it
    /// from their overlays.
    pub fn fit_rect(&self) -> Option<NormRect> {
        if self.fit_region.is_some() {
            return self.fit_region;
        }
        let mut rects = self
            .overlays
            .iter()
            .flat_map(|overlay| match &overlay.kind {
                OverlayKind::Highlight { rects } => rects.clone(),
                OverlayKind::Rectangle { rect, .. } => vec![*rect],
                OverlayKind::Note { .. } => Vec::new(),
            });
        let first = rects.next()?;
        Some(rects.fold(first, NormRect::union))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresentationDeck {
    pub id: String,
    pub title: String,
    pub document_path: String,
    pub document_title: String,
    pub slides: Vec<PresentationSlide>,
    pub created_at: i64,
}

impl PresentationDeck {
    pub fn slide_index(&self, index: usize) -> usize {
        index.min(self.slides.len().saturating_sub(1))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PresentationProgress {
    pub slide: usize,
    #[serde(default)]
    pub done: bool,
}

pub fn presentation_history_item(deck: &PresentationDeck) -> Value {
    json!({ "type": PRESENTATION_ITEM_TYPE, "deck": deck })
}

pub fn quiz_setup_history_item(quiz_id: &str) -> Value {
    json!({ "type": QUIZ_SETUP_ITEM_TYPE, "quiz_id": quiz_id })
}

pub fn quiz_attempt_history_item(quiz_id: &str, attempt_id: &str) -> Value {
    json!({
        "type": QUIZ_ATTEMPT_ITEM_TYPE,
        "quiz_id": quiz_id,
        "attempt_id": attempt_id
    })
}

pub fn hidden_turn_history_item() -> Value {
    json!({ "type": HIDDEN_TURN_ITEM_TYPE })
}

pub fn hidden_user_history_item(text: &str) -> Value {
    json!({ "type": HIDDEN_USER_ITEM_TYPE, "content": text })
}

pub fn steer_user_history_item() -> Value {
    json!({ "type": STEER_USER_ITEM_TYPE })
}

pub fn ai_image_history_item(call_id: &str, caption: Option<&str>, source: Option<&str>) -> Value {
    let mut item = json!({ "type": AI_IMAGE_ITEM_TYPE, "call_id": call_id });
    if let Some(caption) = caption.map(str::trim).filter(|caption| !caption.is_empty()) {
        item["caption"] = Value::String(caption.to_string());
    }
    if let Some(source) = source.map(str::trim).filter(|source| !source.is_empty()) {
        item["source"] = Value::String(source.to_string());
    }
    item
}

// ---------------------------------------------------------------------------
// Presentation tool argument parsing (resolved by the PDF worker)
// ---------------------------------------------------------------------------

pub const MAX_SLIDES_PER_CALL: usize = 4;
pub const MAX_HIGHLIGHTS_PER_SLIDE: usize = 10;
pub const MAX_RECTANGLES_PER_SLIDE: usize = 4;
pub const MAX_NOTES_PER_SLIDE: usize = 4;

#[derive(Clone, Debug)]
pub struct SlideHighlightInput {
    /// IDs from `get_page_layout` (`p<page>:bN` blocks or `p<page>:lN` lines).
    pub targets: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SlideRectInput {
    pub rect: NormRect,
    pub label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SlideNoteInput {
    pub text: String,
    pub point: Option<NormPoint>,
}

#[derive(Clone, Debug)]
pub struct SlideInput {
    pub title: Option<String>,
    pub explanation: String,
    pub page: usize,
    /// Optional `get_page_layout` target ID used to center the slide.
    pub focus: Option<String>,
    pub highlights: Vec<SlideHighlightInput>,
    pub rectangles: Vec<SlideRectInput>,
    pub notes: Vec<SlideNoteInput>,
}

fn arg_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn arg_f32(value: &Value, key: &str) -> Option<f32> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .map(|number| number as f32)
        .filter(|number| number.is_finite())
}

fn arg_usize(value: &Value, key: &str) -> Option<usize> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .map(|number| number as usize)
}

fn parse_rect(value: &Value, what: &str) -> Result<NormRect, String> {
    let (Some(x), Some(y), Some(width), Some(height)) = (
        arg_f32(value, "x"),
        arg_f32(value, "y"),
        arg_f32(value, "width"),
        arg_f32(value, "height"),
    ) else {
        return Err(format!(
            "{what} needs numeric x, y, width and height (fractions of the page)."
        ));
    };
    clamp_to_page(NormRect::new(x, y, width, height))
        .ok_or_else(|| format!("{what} is empty or outside the page."))
}

fn parse_targets(value: &Value, what: &str) -> Result<Vec<String>, String> {
    let Some(items) = value.as_array() else {
        return Err(format!("{what} needs a non-empty \"targets\" array."));
    };
    if items.is_empty() {
        return Err(format!("{what} needs at least one target ID."));
    }
    let mut targets = Vec::with_capacity(items.len());
    for item in items {
        let Some(target) = item
            .as_str()
            .map(str::trim)
            .filter(|target| !target.is_empty())
        else {
            return Err(format!(
                "{what} targets must be non-empty IDs returned by get_page_layout."
            ));
        };
        targets.push(target.to_string());
    }
    Ok(targets)
}

fn parse_slide(value: &Value, label: &str) -> Result<SlideInput, String> {
    if !value.is_object() {
        return Err(format!("{label} must be an object."));
    }
    let Some(explanation) = arg_str(value, "explanation")
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Err(format!("{label} needs a non-empty \"explanation\"."));
    };
    let Some(page) = arg_usize(value, "page").filter(|page| *page >= 1) else {
        return Err(format!("{label} needs a 1-based \"page\" number."));
    };
    let title = arg_str(value, "title")
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let focus = match value.get("focus") {
        Some(Value::Null) | None => None,
        Some(Value::String(target)) => {
            let target = target.trim();
            if target.is_empty() {
                return Err(format!(
                    "{label} focus needs a target ID returned by get_page_layout."
                ));
            }
            Some(target.to_string())
        }
        Some(_) => {
            return Err(format!(
                "{label} focus must be a block or line ID from get_page_layout."
            ));
        }
    };
    let mut highlights = Vec::new();
    if let Some(items) = value.get("highlights").and_then(Value::as_array) {
        if items.len() > MAX_HIGHLIGHTS_PER_SLIDE {
            return Err(format!(
                "{label} has too many highlights (at most {MAX_HIGHLIGHTS_PER_SLIDE})."
            ));
        }
        for (item_index, item) in items.iter().enumerate() {
            let what = format!("{label} highlight {}", item_index + 1);
            let Some(targets_value) = item.get("targets") else {
                return Err(format!(
                    "{what} needs \"targets\" with IDs returned by get_page_layout."
                ));
            };
            let targets = parse_targets(targets_value, &what)?;
            highlights.push(SlideHighlightInput { targets });
        }
    } else if value.get("highlights").is_some_and(|v| !v.is_null()) {
        return Err(format!("{label} \"highlights\" must be an array."));
    }
    let mut rectangles = Vec::new();
    if let Some(items) = value.get("rectangles").and_then(Value::as_array) {
        if items.len() > MAX_RECTANGLES_PER_SLIDE {
            return Err(format!(
                "{label} has too many rectangles (at most {MAX_RECTANGLES_PER_SLIDE})."
            ));
        }
        for (item_index, item) in items.iter().enumerate() {
            let what = format!("{label} rectangle {}", item_index + 1);
            let rect = parse_rect(item, &what)?;
            let label_text = arg_str(item, "label")
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| text.chars().take(80).collect::<String>());
            rectangles.push(SlideRectInput {
                rect,
                label: label_text,
            });
        }
    }
    let mut notes = Vec::new();
    if let Some(items) = value.get("notes").and_then(Value::as_array) {
        if items.len() > MAX_NOTES_PER_SLIDE {
            return Err(format!(
                "{label} has too many notes (at most {MAX_NOTES_PER_SLIDE})."
            ));
        }
        for (item_index, item) in items.iter().enumerate() {
            let what = format!("{label} note {}", item_index + 1);
            let Some(text) = arg_str(item, "text")
                .map(str::trim)
                .filter(|text| !text.is_empty())
            else {
                return Err(format!("{what} needs non-empty \"text\"."));
            };
            let point = match (arg_f32(item, "x"), arg_f32(item, "y")) {
                (Some(x), Some(y)) => Some(NormPoint {
                    x: x.clamp(0.02, 0.86),
                    y: y.clamp(0.02, 0.9),
                }),
                (None, None) => None,
                _ => {
                    return Err(format!(
                        "{what} needs both x and y (fractions of the page) or neither."
                    ));
                }
            };
            notes.push(SlideNoteInput {
                text: text.chars().take(280).collect(),
                point,
            });
        }
    }
    Ok(SlideInput {
        title,
        explanation: explanation.to_string(),
        page,
        focus,
        highlights,
        rectangles,
        notes,
    })
}

/// Validate one `presentation_add_slides` tool call.
pub fn parse_presentation_slides(args: &Value) -> Result<Vec<SlideInput>, String> {
    let Some(slides) = args.get("slides").and_then(Value::as_array) else {
        return Err("presentation_add_slides needs a \"slides\" array.".to_string());
    };
    if slides.is_empty() {
        return Err("Add at least one slide.".to_string());
    }
    if slides.len() > MAX_SLIDES_PER_CALL {
        return Err(format!(
            "Add at most {MAX_SLIDES_PER_CALL} slides per call (got {}). Split the batch.",
            slides.len()
        ));
    }
    let mut out = Vec::with_capacity(slides.len());
    for (index, slide) in slides.iter().enumerate() {
        let label = format!("Slide {}", index + 1);
        out.push(parse_slide(slide, &label)?);
    }
    Ok(out)
}

/// Validate one `presentation_update_slide` tool call.
pub fn parse_presentation_update(args: &Value) -> Result<(usize, SlideInput), String> {
    let Some(slide_number) = arg_usize(args, "slide").filter(|slide| *slide >= 1) else {
        return Err("presentation_update_slide needs a 1-based \"slide\" number.".to_string());
    };
    let label = format!("Slide {slide_number}");
    let slide = parse_slide(args, &label)?;
    Ok((slide_number, slide))
}

// ---------------------------------------------------------------------------
// Quiz state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuizSetup {
    pub id: String,
    pub conversation_id: String,
    pub title: String,
    pub scope: String,
    #[serde(default)]
    pub instructions: String,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuizAttemptStatus {
    #[default]
    Active,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuizVerdict {
    Correct,
    Wrong,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuizQuestion {
    pub id: String,
    pub prompt: String,
    pub answer: String,
    #[serde(default)]
    pub explanation: String,
    #[serde(default)]
    pub options: Vec<String>,
    /// Per-option explanations (aligned with `options`); empty for older
    /// saved questions or legacy string-only options.
    #[serde(default)]
    pub option_feedback: Vec<String>,
    /// Correct option indices for snappy local multiple-choice grading.
    #[serde(default)]
    pub correct_options: Vec<usize>,
    /// Option indices the user selected for a multiple-choice question.
    #[serde(default)]
    pub selected_options: Vec<usize>,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    #[serde(default)]
    pub user_answer: Option<String>,
    #[serde(default)]
    pub verdict: Option<QuizVerdict>,
    #[serde(default)]
    pub feedback: Option<String>,
    #[serde(default)]
    pub revealed: bool,
    #[serde(default)]
    pub attempts: u32,
}

impl QuizQuestion {
    /// True once the user answered correctly, skipped, or revealed the answer.
    pub fn resolved(&self) -> bool {
        matches!(
            self.verdict,
            Some(QuizVerdict::Correct | QuizVerdict::Skipped)
        ) || self.revealed
    }

    /// True when the question was shown and has not been resolved or tried yet.
    pub fn awaiting_first_answer(&self) -> bool {
        self.user_answer.is_none() && self.verdict.is_none() && !self.revealed
    }

    /// Multiple-choice questions whose options carry correctness data can be
    /// graded locally without another AI turn.
    pub fn has_local_grading(&self) -> bool {
        !self.options.is_empty()
            && !self.correct_options.is_empty()
            && self
                .correct_options
                .iter()
                .all(|index| *index < self.options.len())
            && (self.multiple || self.correct_options.len() == 1)
    }

    pub fn option_feedback_text(&self, index: usize) -> &str {
        self.option_feedback
            .get(index)
            .map(String::as_str)
            .unwrap_or("")
    }

    /// Option indices the user chose. Newer attempts persist this directly;
    /// older saved attempts fall back to matching the stored answer text.
    pub fn chosen_options(&self) -> Vec<usize> {
        let mut chosen: Vec<usize> = self
            .selected_options
            .iter()
            .copied()
            .filter(|index| *index < self.options.len())
            .collect();
        chosen.sort_unstable();
        chosen.dedup();
        if !chosen.is_empty() || self.options.is_empty() {
            return chosen;
        }
        let Some(answer) = self.user_answer.as_deref() else {
            return chosen;
        };
        if let Some(index) = self.options.iter().position(|option| option == answer) {
            chosen.push(index);
        }
        chosen
    }

    /// Grade a multiple-choice submission locally. Returns the verdict and a
    /// compact hint built from the selected wrong options' explanations.
    pub fn grade_local(&self, selected: &[usize]) -> (QuizVerdict, Option<String>) {
        let mut picked: Vec<usize> = selected
            .iter()
            .copied()
            .filter(|index| *index < self.options.len())
            .collect();
        picked.sort_unstable();
        picked.dedup();
        let mut correct = self.correct_options.clone();
        correct.sort_unstable();
        correct.dedup();
        if picked == correct {
            return (QuizVerdict::Correct, None);
        }
        let mut lines = Vec::new();
        for index in picked {
            if correct.contains(&index) {
                continue;
            }
            let option = self
                .options
                .get(index)
                .map(String::as_str)
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let explanation = self.option_feedback_text(index).trim();
            if explanation.is_empty() {
                lines.push(format!("- {option} isn't correct."));
            } else {
                lines.push(format!("- {option}: {explanation}"));
            }
        }
        if lines.is_empty() {
            lines.push("Not every correct choice was selected.".to_string());
        }
        let feedback = Some(lines.join("\n"));
        (QuizVerdict::Wrong, feedback)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuizAttempt {
    pub id: String,
    pub quiz_id: String,
    pub conversation_id: String,
    pub created_at: i64,
    #[serde(default)]
    pub status: QuizAttemptStatus,
    #[serde(default)]
    pub questions: Vec<QuizQuestion>,
    #[serde(default)]
    pub current: usize,
    /// True while a hidden AI turn is producing the next question or grading.
    #[serde(default)]
    pub pending: bool,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl QuizAttempt {
    pub fn sanitize_loaded(&mut self) {
        self.pending = false;
        if self.questions.is_empty() {
            self.current = 0;
        } else {
            self.current = self.current.min(self.questions.len() - 1);
        }
        // An active question interrupted before grading returns to an editable
        // unanswered state instead of getting stuck.
        if self.status == QuizAttemptStatus::Active
            && let Some(question) = self.questions.get_mut(self.current)
            && question.user_answer.is_some()
            && question.verdict.is_none()
            && !question.revealed
        {
            question.user_answer = None;
            question.attempts = question.attempts.saturating_sub(1);
        }
    }

    pub fn current_question(&self) -> Option<&QuizQuestion> {
        self.questions.get(self.current)
    }

    pub fn current_question_mut(&mut self) -> Option<&mut QuizQuestion> {
        let index = self.current;
        self.questions.get_mut(index)
    }

    pub fn at_last_question(&self) -> bool {
        self.current + 1 >= self.questions.len()
    }
}

#[derive(Clone, Debug)]
pub struct QuizImageInput {
    pub page: usize,
    pub rect: Option<NormRect>,
}

#[derive(Clone, Debug)]
pub struct QuizQuestionDraft {
    pub prompt: String,
    pub answer: String,
    pub explanation: String,
    pub options: Vec<String>,
    pub option_feedback: Vec<String>,
    pub correct_options: Vec<usize>,
    pub multiple: bool,
    pub images: Vec<QuizImageInput>,
}

pub const MAX_QUIZ_OPTIONS: usize = 8;
pub const MAX_QUIZ_IMAGES: usize = 2;
pub const MAX_QUIZ_QUESTION_CHARS: usize = 4_000;
pub const MAX_QUIZ_ANSWER_CHARS: usize = 2_000;
pub const MAX_QUIZ_EXPLANATION_CHARS: usize = 4_000;
pub const MAX_QUIZ_OPTION_EXPLANATION_CHARS: usize = 1_000;

/// Validate a `quiz_ask_question` tool call.
pub fn parse_quiz_question(args: &Value) -> Result<QuizQuestionDraft, String> {
    let Some(prompt) = arg_str(args, "prompt")
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Err("quiz_ask_question needs a non-empty \"prompt\".".to_string());
    };
    let Some(answer) = arg_str(args, "answer")
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Err("quiz_ask_question needs a non-empty \"answer\".".to_string());
    };
    let explanation = arg_str(args, "explanation")
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(MAX_QUIZ_EXPLANATION_CHARS)
        .collect::<String>();
    let multiple = args
        .get("multiple")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut options = Vec::new();
    let mut option_feedback = Vec::new();
    let mut correct_options = Vec::new();
    let mut object_options = false;
    let mut string_options = false;
    if let Some(items) = args.get("options").and_then(Value::as_array) {
        if items.len() > MAX_QUIZ_OPTIONS {
            return Err(format!("At most {MAX_QUIZ_OPTIONS} options are allowed."));
        }
        for item in items {
            if let Some(text) = item.as_str() {
                if object_options {
                    return Err(
                        "Options must be all strings or all objects with text/correct.".to_string(),
                    );
                }
                string_options = true;
                let option = text.trim();
                if option.is_empty() {
                    return Err("Every option must be a non-empty string.".to_string());
                }
                if options.iter().any(|existing: &String| existing == option) {
                    return Err(format!("Duplicate option \"{option}\"."));
                }
                options.push(option.to_string());
                option_feedback.push(String::new());
            } else if let Some(object) = item.as_object() {
                if string_options {
                    return Err(
                        "Options must be all strings or all objects with text/correct.".to_string(),
                    );
                }
                object_options = true;
                let Some(option) = object
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                else {
                    return Err("Every option object needs a non-empty \"text\".".to_string());
                };
                if options.iter().any(|existing: &String| existing == option) {
                    return Err(format!("Duplicate option \"{option}\"."));
                }
                let Some(correct) = object.get("correct").and_then(Value::as_bool) else {
                    return Err(format!("Option \"{option}\" needs a boolean \"correct\"."));
                };
                let explanation: String = object
                    .get("explanation")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .chars()
                    .take(MAX_QUIZ_OPTION_EXPLANATION_CHARS)
                    .collect();
                options.push(option.to_string());
                option_feedback.push(explanation);
                if correct {
                    correct_options.push(options.len() - 1);
                }
            } else {
                return Err(
                    "Every option must be a string or an object with \"text\" and \"correct\"."
                        .to_string(),
                );
            }
        }
        if options.len() == 1 {
            return Err("Multiple-choice questions need at least 2 options.".to_string());
        }
        if object_options {
            if correct_options.is_empty() {
                return Err(
                    "Multiple-choice options need at least one option with \"correct\": true."
                        .to_string(),
                );
            }
            if multiple && correct_options.len() < 2 {
                return Err(
                    "\"multiple\": true needs at least two options with \"correct\": true."
                        .to_string(),
                );
            }
            if !multiple && correct_options.len() != 1 {
                return Err(
                    "Mark exactly one option correct, or set \"multiple\": true for multiple correct answers."
                        .to_string(),
                );
            }
        }
    }
    if multiple && options.is_empty() {
        return Err("\"multiple\" requires an options array.".to_string());
    }
    let mut images = Vec::new();
    if let Some(items) = args.get("images").and_then(Value::as_array) {
        if items.len() > MAX_QUIZ_IMAGES {
            return Err(format!("At most {MAX_QUIZ_IMAGES} images per question."));
        }
        for item in items {
            let Some(page) = arg_usize(item, "page").filter(|page| *page >= 1) else {
                return Err("Each quiz image needs a 1-based \"page\".".to_string());
            };
            let rect = if item.get("x").is_some()
                || item.get("y").is_some()
                || item.get("width").is_some()
                || item.get("height").is_some()
            {
                Some(parse_rect(item, "Quiz image region")?)
            } else {
                None
            };
            images.push(QuizImageInput { page, rect });
        }
    }
    Ok(QuizQuestionDraft {
        prompt: prompt.chars().take(MAX_QUIZ_QUESTION_CHARS).collect(),
        answer: answer.chars().take(MAX_QUIZ_ANSWER_CHARS).collect(),
        explanation,
        options,
        option_feedback,
        correct_options,
        multiple,
        images,
    })
}

pub fn parse_quiz_create(args: &Value) -> Result<(String, String, String), String> {
    let Some(title) = arg_str(args, "title")
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Err("quiz_create needs a non-empty \"title\".".to_string());
    };
    let Some(scope) = arg_str(args, "scope")
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        return Err("quiz_create needs a non-empty \"scope\".".to_string());
    };
    let instructions = arg_str(args, "instructions")
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Ok((
        title.chars().take(120).collect(),
        scope.chars().take(600).collect(),
        instructions.chars().take(600).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_presentation_slides_and_rejects_bad_targets() {
        let args = json!({
            "slides": [
                {
                    "title": "Idea",
                    "explanation": "Look at the **definition**.",
                    "page": 4,
                    "focus": "p4:b2",
                    "highlights": [
                        {"targets": ["p4:b2"]},
                        {"targets": ["p4:l8", "p4:l9"]}
                    ],
                    "rectangles": [{"x": 0.1, "y": 0.5, "width": 0.4, "height": 0.2, "label": "Eq. 2"}],
                    "notes": [{"text": "Remember this"}, {"text": "Pinned", "x": 0.7, "y": 0.6}]
                }
            ]
        });
        let slides = parse_presentation_slides(&args).unwrap();
        assert_eq!(slides.len(), 1);
        assert_eq!(slides[0].page, 4);
        assert_eq!(slides[0].focus.as_deref(), Some("p4:b2"));
        assert_eq!(slides[0].highlights.len(), 2);
        assert_eq!(slides[0].highlights[0].targets, vec!["p4:b2"]);
        assert_eq!(slides[0].highlights[1].targets, vec!["p4:l8", "p4:l9"]);
        assert_eq!(slides[0].notes[1].point.unwrap().x, 0.7);

        let update = parse_presentation_update(&json!({
            "slide": 3,
            "explanation": "Corrected.",
            "page": 4,
            "highlights": [{"targets": ["p4:l8"]}]
        }))
        .unwrap();
        assert_eq!(update.0, 3);
        assert_eq!(update.1.highlights[0].targets, vec!["p4:l8"]);

        let too_many = json!({"slides": vec![json!({"explanation":"x","page":1}); 5]});
        assert!(parse_presentation_slides(&too_many).is_err());
        let bad_rect = json!({"slides": [{
            "explanation": "x",
            "page": 1,
            "rectangles": [{"x": 1.2, "y": 0.1, "width": 0.2, "height": 0.1}]
        }]});
        assert!(parse_presentation_slides(&bad_rect).is_err());
        let empty_targets = json!({"slides": [{
            "explanation": "x",
            "page": 1,
            "highlights": [{"targets": []}]
        }]});
        assert!(parse_presentation_slides(&empty_targets).is_err());
        let legacy_text = json!({"slides": [{
            "explanation": "x",
            "page": 1,
            "highlights": [{"text": "old style"}]
        }]});
        assert!(parse_presentation_slides(&legacy_text).is_err());
        let no_topic = json!({"slides": [{"explanation": " ", "page": 1}]});
        assert!(parse_presentation_slides(&no_topic).is_err());
        let missing_slide = json!({"explanation": "x", "page": 1});
        assert!(parse_presentation_update(&missing_slide).is_err());
    }

    #[test]
    fn parses_quiz_question_and_options() {
        let args = json!({
            "prompt": "Pick the prime",
            "answer": "7",
            "explanation": "7 has no divisors.",
            "options": ["4", "7", "9"],
            "images": [{"page": 2}, {"page": 3, "x": 0.1, "y": 0.1, "width": 0.4, "height": 0.2}]
        });
        let draft = parse_quiz_question(&args).unwrap();
        assert_eq!(draft.options.len(), 3);
        assert!(!draft.multiple);
        assert_eq!(draft.images.len(), 2);
        assert!(draft.images[0].rect.is_none());
        assert!(draft.images[1].rect.is_some());

        let single = json!({"prompt": "Q", "answer": "A", "options": ["only"]});
        assert!(parse_quiz_question(&single).is_err());
        let dup = json!({"prompt": "Q", "answer": "A", "options": ["x", "x"]});
        assert!(parse_quiz_question(&dup).is_err());
        let no_answer = json!({"prompt": "Q"});
        assert!(parse_quiz_question(&no_answer).is_err());

        let object_args = json!({
            "prompt": "Pick the prime",
            "answer": "7",
            "options": [
                {"text": "4", "correct": false, "explanation": "4 is composite."},
                {"text": "7", "correct": true, "explanation": "7 has no divisors."},
                {"text": "9", "correct": false, "explanation": "9 = 3 x 3."}
            ]
        });
        let draft = parse_quiz_question(&object_args).unwrap();
        assert_eq!(draft.options, vec!["4", "7", "9"]);
        assert_eq!(draft.correct_options, vec![1]);
        assert_eq!(draft.option_feedback[0], "4 is composite.");
        assert_eq!(draft.option_feedback[1], "7 has no divisors.");
        let wrong_multiple = json!({
            "prompt": "Q",
            "answer": "A",
            "multiple": true,
            "options": [
                {"text": "A", "correct": true},
                {"text": "B", "correct": false}
            ]
        });
        assert!(parse_quiz_question(&wrong_multiple).is_err());
        let multiple_args = json!({
            "prompt": "Choose both",
            "answer": "A and B",
            "multiple": true,
            "options": [
                {"text": "A", "correct": true, "explanation": "A is right."},
                {"text": "B", "correct": true, "explanation": "B is right."},
                {"text": "C", "correct": false, "explanation": "C is wrong."}
            ]
        });
        let multiple = parse_quiz_question(&multiple_args).unwrap();
        assert_eq!(multiple.correct_options, vec![0, 1]);
        let question = QuizQuestion {
            id: "q-local".to_string(),
            prompt: "Choose both".to_string(),
            answer: "A and B".to_string(),
            explanation: String::new(),
            options: multiple.options.clone(),
            option_feedback: multiple.option_feedback.clone(),
            correct_options: multiple.correct_options.clone(),
            selected_options: vec![0, 2],
            multiple: true,
            images: Vec::new(),
            user_answer: None,
            verdict: None,
            feedback: None,
            revealed: false,
            attempts: 0,
        };
        assert!(question.has_local_grading());
        assert_eq!(question.chosen_options(), vec![0, 2]);
        let mut legacy = question.clone();
        legacy.selected_options.clear();
        legacy.user_answer = Some("B".to_string());
        assert_eq!(legacy.chosen_options(), vec![1]);
        assert_eq!(question.grade_local(&[0, 1]).0, QuizVerdict::Correct);
        let (verdict, feedback) = question.grade_local(&[0, 2]);
        assert_eq!(verdict, QuizVerdict::Wrong);
        assert!(feedback.unwrap().contains("C is wrong."));
    }

    #[test]
    fn quiz_attempt_and_setup_round_trip_with_defaults() {
        let setup = QuizSetup {
            id: "quiz-1".to_string(),
            conversation_id: "conv".to_string(),
            title: "Cells".to_string(),
            scope: "Pages 10-12, organelles".to_string(),
            instructions: String::new(),
            created_at: 5,
        };
        let json = serde_json::to_string(&setup).unwrap();
        assert_eq!(serde_json::from_str::<QuizSetup>(&json).unwrap(), setup);

        let mut attempt = QuizAttempt {
            id: "attempt-1".to_string(),
            quiz_id: "quiz-1".to_string(),
            conversation_id: "conv".to_string(),
            created_at: 6,
            status: QuizAttemptStatus::Active,
            questions: Vec::new(),
            current: 9,
            pending: true,
            last_error: None,
        };
        attempt.sanitize_loaded();
        assert!(!attempt.pending);
        assert_eq!(attempt.current, 0);
        let q = QuizQuestion {
            id: "q1".to_string(),
            prompt: "Q".to_string(),
            answer: "A".to_string(),
            explanation: String::new(),
            options: Vec::new(),
            option_feedback: Vec::new(),
            correct_options: Vec::new(),
            selected_options: Vec::new(),
            multiple: false,
            images: Vec::new(),
            user_answer: None,
            verdict: None,
            feedback: None,
            revealed: false,
            attempts: 0,
        };
        assert!(q.awaiting_first_answer());
        assert!(!q.resolved());
        let mut skipped = q.clone();
        skipped.verdict = Some(QuizVerdict::Skipped);
        assert!(skipped.resolved());
    }
}

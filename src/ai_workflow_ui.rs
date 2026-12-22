//! UI cards for `@presentation` decks and `@quiz` setups/attempts inside the
//! AI transcript. All painting uses the design-system tokens and widgets.

use std::sync::Arc;

use eframe::egui::{
    self, Align, CornerRadius, Frame, Label, Layout, Margin, Response, RichText, Sense, Stroke,
    StrokeKind, TextEdit, Ui, pos2, vec2,
};

use crate::ai::responses::ImageAttachment;
use crate::ai::workflow::{
    PresentationDeck, PresentationProgress, QuizAttempt, QuizAttemptStatus, QuizQuestion,
    QuizSetup, QuizVerdict,
};
use crate::ai_ui;
use crate::icons::{Icon, paint_icon};
use crate::theme::{Palette, fonts};
use crate::widgets::{ButtonKind, button};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentationCardAction {
    Previous,
    Next,
    Done,
    Replay,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QuizCardAction {
    StartQuiz,
    Submit,
    TryAgain,
    ShowAnswer,
    Previous,
    Next,
    Finish,
    ViewImage(ImageAttachment),
}

/// Transient text/selection state for the active quiz input box.
#[derive(Clone, Debug, Default)]
pub struct QuizInputDraft {
    pub question_id: String,
    pub text: String,
    pub selected: Vec<bool>,
}

impl QuizInputDraft {
    pub fn sync(&mut self, question: &QuizQuestion) {
        if self.question_id != question.id {
            self.question_id = question.id.clone();
            self.text.clear();
            self.selected = vec![false; question.options.len()];
        } else if self.selected.len() != question.options.len() {
            self.selected.resize(question.options.len(), false);
        }
    }

    pub fn reset_for(&mut self, question: &QuizQuestion) {
        self.question_id = question.id.clone();
        self.text.clear();
        self.selected = vec![false; question.options.len()];
    }

    pub fn answer_text(&self, question: &QuizQuestion) -> Option<String> {
        if question.options.is_empty() {
            let text = self.text.trim();
            (!text.is_empty()).then(|| text.to_string())
        } else {
            let picked: Vec<&str> = question
                .options
                .iter()
                .enumerate()
                .filter(|(index, _)| self.selected.get(*index).copied().unwrap_or(false))
                .map(|(_, option)| option.as_str())
                .collect();
            (!picked.is_empty()).then(|| picked.join(", "))
        }
    }
}

fn card_frame(pal: &Palette) -> Frame {
    Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.hairline))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(14))
}

fn card_header(ui: &mut Ui, pal: &Palette, title: &str, meta: &str) {
    ui.horizontal(|ui| {
        paint_icon(
            ui.painter(),
            egui::Rect::from_center_size(
                pos2(ui.cursor().min.x + 8.0, ui.cursor().min.y + 9.0),
                vec2(16.0, 16.0),
            ),
            Icon::Robot,
            pal.accent_text,
            1.55,
        );
        ui.add_space(22.0);
        ui.label(
            RichText::new(title)
                .font(fonts::ui_medium(13.5))
                .color(pal.ink),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(meta).font(fonts::ui(11.5)).color(pal.muted));
        });
    });
}

fn status_line(ui: &mut Ui, pal: &Palette, icon: Icon, text: &str, danger: bool) {
    ui.horizontal(|ui| {
        let color = if danger { pal.danger } else { pal.accent_text };
        paint_icon(
            ui.painter(),
            egui::Rect::from_center_size(
                pos2(ui.cursor().min.x + 7.0, ui.cursor().min.y + 8.0),
                vec2(14.0, 14.0),
            ),
            icon,
            color,
            1.7,
        );
        ui.add_space(20.0);
        ui.label(
            RichText::new(text)
                .font(fonts::ui_medium(12.5))
                .color(if danger { pal.danger } else { pal.ink }),
        );
    });
}

/// Presentation card shown in the transcript: current slide's scoped
/// explanation plus Previous / Next / Done controls.
pub fn presentation_card_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    content_w: f32,
    deck: &Arc<PresentationDeck>,
    progress: &PresentationProgress,
) -> Option<PresentationCardAction> {
    if deck.slides.is_empty() {
        return None;
    }
    let slide_index = deck.slide_index(progress.slide);
    let slide = &deck.slides[slide_index];
    let mut action = None;
    card_frame(pal).show(ui, |ui| {
        ui.set_width((content_w - 28.0).max(160.0));
        let meta = if progress.done {
            format!("Finished · Page {}", slide.page)
        } else {
            format!(
                "Slide {} of {} · Page {}",
                slide_index + 1,
                deck.slides.len(),
                slide.page
            )
        };
        card_header(ui, pal, &deck.title, &meta);
        ui.add_space(8.0);
        if let Some(title) = slide
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
        {
            ui.label(
                RichText::new(title)
                    .font(fonts::ui_medium(12.5))
                    .color(pal.ink),
            );
            ui.add_space(4.0);
        }
        ai_ui::markdown_ui_scaled(ui, pal, &slide.explanation, zoom);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if progress.done {
                ui.label(
                    RichText::new("Finished")
                        .font(fonts::ui(11.5))
                        .color(pal.muted),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if progress.done {
                    if button(ui, pal, "Replay", None, ButtonKind::Primary, true, 0.0).clicked() {
                        action = Some(PresentationCardAction::Replay);
                    }
                    ui.add_space(8.0);
                    if button(
                        ui,
                        pal,
                        "Previous",
                        Some(Icon::ChevronLeft),
                        ButtonKind::Secondary,
                        slide_index > 0,
                        0.0,
                    )
                    .clicked()
                    {
                        action = Some(PresentationCardAction::Previous);
                    }
                } else {
                    let last = slide_index + 1 >= deck.slides.len();
                    let primary_label = if last { "Done" } else { "Next" };
                    let primary_icon = if last { None } else { Some(Icon::ChevronRight) };
                    if button(
                        ui,
                        pal,
                        primary_label,
                        primary_icon,
                        ButtonKind::Primary,
                        true,
                        0.0,
                    )
                    .clicked()
                    {
                        action = Some(if last {
                            PresentationCardAction::Done
                        } else {
                            PresentationCardAction::Next
                        });
                    }
                    ui.add_space(8.0);
                    if button(
                        ui,
                        pal,
                        "Previous",
                        Some(Icon::ChevronLeft),
                        ButtonKind::Secondary,
                        slide_index > 0,
                        0.0,
                    )
                    .clicked()
                    {
                        action = Some(PresentationCardAction::Previous);
                    }
                }
            });
        });
    });
    action
}

/// `@quiz` setup card. The Start quiz button is always rendered so the user
/// can begin another attempt with the same instructions at any time.
pub fn quiz_setup_card_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    content_w: f32,
    setup: &QuizSetup,
) -> Option<QuizCardAction> {
    let mut action = None;
    card_frame(pal).show(ui, |ui| {
        ui.set_width((content_w - 28.0).max(160.0));
        card_header(ui, pal, &setup.title, "Quiz");
        ui.add_space(8.0);
        ai_ui::markdown_ui_scaled(ui, pal, &setup.scope, zoom);
        if !setup.instructions.trim().is_empty() {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Instructions")
                    .font(fonts::ui_medium(11.5))
                    .color(pal.muted),
            );
            ui.add_space(2.0);
            ai_ui::markdown_ui_scaled(ui, pal, &setup.instructions, zoom);
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Questions are asked one at a time; each attempt is saved below.")
                    .font(fonts::ui(11.5))
                    .color(pal.muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, pal, "Start quiz", None, ButtonKind::Primary, true, 0.0).clicked() {
                    action = Some(QuizCardAction::StartQuiz);
                }
            });
        });
    });
    action
}

fn option_row(ui: &mut Ui, pal: &Palette, text: &str, selected: bool) -> Response {
    let width = ui.available_width();
    let text_w = (width - 40.0).max(60.0);
    let job = egui::text::LayoutJob::simple(
        text.to_string(),
        fonts::ui(12.5),
        if selected { pal.accent_text } else { pal.ink },
        text_w,
    );
    let galley = ui.painter().layout_job(job);
    let height = (galley.size().y + 16.0).max(34.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hovered = response.hovered();
    let (fill, stroke) = if selected {
        (pal.accent_soft, Some(pal.accent_soft_border))
    } else if hovered {
        (pal.hover, Some(pal.hairline))
    } else {
        (pal.surface_alt, Some(pal.hairline_soft))
    };
    let painter = ui.painter().with_clip_rect(ui.clip_rect());
    painter.rect_filled(rect, CornerRadius::same(4), fill);
    if let Some(stroke_color) = stroke {
        painter.rect_stroke(
            rect.shrink(0.5),
            CornerRadius::same(4),
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
    }
    let box_rect =
        egui::Rect::from_center_size(pos2(rect.min.x + 17.0, rect.min.y + 17.0), vec2(14.0, 14.0));
    if selected {
        painter.rect_filled(box_rect, CornerRadius::same(2), pal.accent);
        paint_icon(&painter, box_rect, Icon::Check, pal.on_accent, 1.7);
    } else {
        painter.rect_stroke(
            box_rect.shrink(0.5),
            CornerRadius::same(2),
            Stroke::new(1.0, pal.muted),
            StrokeKind::Inside,
        );
    }
    let text_pos = pos2(rect.min.x + 34.0, rect.center().y - galley.size().y * 0.5);
    let color = if selected { pal.accent_text } else { pal.ink };
    painter.galley(text_pos, galley, color);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn render_question_images(
    ui: &mut Ui,
    ctx: &egui::Context,
    textures: &mut ai_ui::ImageTextureCache,
    question: &QuizQuestion,
    content_w: f32,
    action: &mut Option<QuizCardAction>,
) {
    if question.images.is_empty() {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let max_w = (content_w - 64.0).clamp(140.0, 560.0);
        for image in &question.images {
            if ai_ui::paint_image_thumbnail(ui, ctx, textures, image, max_w, 340.0) {
                *action = Some(QuizCardAction::ViewImage(image.clone()));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn question_prompt_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    q: &QuizQuestion,
    ctx: &egui::Context,
    textures: &mut ai_ui::ImageTextureCache,
    content_w: f32,
    action: &mut Option<QuizCardAction>,
) {
    ai_ui::markdown_ui_scaled(ui, pal, &q.prompt, zoom);
    render_question_images(ui, ctx, textures, q, content_w, action);
}

fn review_answer_ui(
    ui: &mut Ui,
    pal: &Palette,
    zoom: f32,
    q: &QuizQuestion,
    show_explanation: bool,
) {
    ui.add_space(8.0);
    let your_answer = q.user_answer.as_deref().unwrap_or("No answer");
    Frame::NONE
        .fill(pal.surface_alt)
        .stroke(Stroke::new(1.0, pal.hairline_soft))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Your answer")
                    .font(fonts::ui_medium(11.5))
                    .color(pal.muted),
            );
            ui.add_space(2.0);
            ai_ui::markdown_ui_scaled(ui, pal, your_answer, zoom);
        });
    if let Some(verdict) = q.verdict {
        ui.add_space(8.0);
        match verdict {
            QuizVerdict::Correct => status_line(ui, pal, Icon::Check, "Correct", false),
            QuizVerdict::Wrong => status_line(ui, pal, Icon::X, "Not quite", true),
        }
        if verdict == QuizVerdict::Wrong
            && let Some(feedback) = q
                .feedback
                .as_deref()
                .map(str::trim)
                .filter(|f| !f.is_empty())
        {
            ui.add_space(4.0);
            ai_ui::markdown_ui_scaled(ui, pal, feedback, zoom);
        }
    }
    if q.verdict.is_none() && q.user_answer.is_some() && !q.revealed {
        ui.add_space(8.0);
        ui.label(
            RichText::new("Not graded yet")
                .font(fonts::ui_medium(12.0))
                .color(pal.muted),
        );
    }
    if q.revealed || show_explanation {
        ui.add_space(8.0);
        ui.label(
            RichText::new("Answer")
                .font(fonts::ui_medium(11.5))
                .color(pal.muted),
        );
        ui.add_space(2.0);
        ai_ui::markdown_ui_scaled(ui, pal, &q.answer, zoom);
        if !q.explanation.trim().is_empty() {
            ui.add_space(6.0);
            ai_ui::markdown_ui_scaled(ui, pal, &q.explanation, zoom);
        }
    }
}

fn quiz_footer(
    ui: &mut Ui,
    pal: &Palette,
    finished: bool,
    can_previous: bool,
    can_next: bool,
    can_finish: bool,
) -> Option<QuizCardAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        if finished {
            ui.label(
                RichText::new("Finished")
                    .font(fonts::ui(11.5))
                    .color(pal.muted),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !finished {
                if button(
                    ui,
                    pal,
                    "Finish quiz",
                    None,
                    ButtonKind::Ghost,
                    can_finish,
                    0.0,
                )
                .clicked()
                {
                    action = Some(QuizCardAction::Finish);
                }
                ui.add_space(4.0);
            }
            if button(
                ui,
                pal,
                "Next",
                Some(Icon::ChevronRight),
                ButtonKind::Secondary,
                can_next,
                0.0,
            )
            .clicked()
            {
                action = Some(QuizCardAction::Next);
            }
            ui.add_space(4.0);
            if button(
                ui,
                pal,
                "Previous",
                Some(Icon::ChevronLeft),
                ButtonKind::Secondary,
                can_previous,
                0.0,
            )
            .clicked()
            {
                action = Some(QuizCardAction::Previous);
            }
        });
    });
    action
}

/// One quiz attempt card: live question/input/footer while active, saved
/// review after finishing.
#[allow(clippy::too_many_arguments)]
pub fn quiz_attempt_card_ui(
    ui: &mut Ui,
    pal: &Palette,
    ctx: &egui::Context,
    zoom: f32,
    content_w: f32,
    attempt: &QuizAttempt,
    setup: Option<&QuizSetup>,
    input: &mut QuizInputDraft,
    textures: &mut ai_ui::ImageTextureCache,
) -> Option<QuizCardAction> {
    let mut action = None;
    let finished = attempt.status == QuizAttemptStatus::Finished;
    let total = attempt.questions.len();
    let current_index = attempt.current;
    let correct_count = attempt
        .questions
        .iter()
        .filter(|q| q.verdict == Some(QuizVerdict::Correct))
        .count();
    card_frame(pal).show(ui, |ui| {
        ui.set_width((content_w - 28.0).max(160.0));
        let title = setup.map(|s| s.title.as_str()).unwrap_or("Quiz");
        let meta = if total == 0 {
            if finished {
                "Finished".to_string()
            } else {
                "Preparing question".to_string()
            }
        } else if finished {
            format!("Finished · {correct_count} of {total} correct")
        } else {
            format!(
                "Question {} of {}",
                current_index + 1,
                total.max(current_index + 1)
            )
        };
        card_header(ui, pal, title, &meta);
        ui.add_space(8.0);

        if total == 0 {
            if attempt.pending {
                ui.label(
                    RichText::new("Preparing the first question…")
                        .font(fonts::ui(12.5))
                        .color(pal.muted),
                );
            } else if finished {
                ui.label(
                    RichText::new("No questions were answered in this attempt.")
                        .font(fonts::ui(12.5))
                        .color(pal.muted),
                );
            }
            if let Some(error) = attempt.last_error.as_deref()
                && !attempt.pending
            {
                ui.add_space(4.0);
                ui.add(
                    Label::new(RichText::new(error).font(fonts::ui(12.0)).color(pal.danger)).wrap(),
                );
            }
            ui.add_space(10.0);
            let footer = quiz_footer(
                ui,
                pal,
                finished,
                false,
                !finished && !attempt.pending,
                !finished,
            );
            if footer.is_some() {
                action = footer;
            }
            return;
        }

        let Some(q) = attempt.questions.get(current_index) else {
            return;
        };
        let latest = current_index + 1 == total;
        let review = finished || !latest;

        question_prompt_ui(ui, pal, zoom, q, ctx, textures, content_w, &mut action);

        if review {
            ui.add_space(6.0);
            review_answer_ui(ui, pal, zoom, q, true);
        } else {
            // Latest question of an active attempt.
            input.sync(q);
            match q.verdict {
                Some(QuizVerdict::Correct) => {
                    ui.add_space(8.0);
                    status_line(ui, pal, Icon::Check, "Correct", false);
                    if attempt.pending {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Preparing the next question…")
                                .font(fonts::ui(11.5))
                                .color(pal.muted),
                        );
                    }
                }
                Some(QuizVerdict::Wrong) if !q.revealed => {
                    ui.add_space(8.0);
                    Frame::NONE
                        .fill(pal.surface_alt)
                        .stroke(Stroke::new(1.0, pal.hairline_soft))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("Your answer")
                                    .font(fonts::ui_medium(11.5))
                                    .color(pal.muted),
                            );
                            ui.add_space(2.0);
                            ai_ui::markdown_ui_scaled(
                                ui,
                                pal,
                                q.user_answer.as_deref().unwrap_or("No answer"),
                                zoom,
                            );
                        });
                    ui.add_space(8.0);
                    status_line(ui, pal, Icon::X, "Not quite", true);
                    if let Some(feedback) = q
                        .feedback
                        .as_deref()
                        .map(str::trim)
                        .filter(|f| !f.is_empty())
                    {
                        ui.add_space(4.0);
                        ai_ui::markdown_ui_scaled(ui, pal, feedback, zoom);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if button(
                            ui,
                            pal,
                            "Try again",
                            None,
                            ButtonKind::Secondary,
                            !attempt.pending,
                            0.0,
                        )
                        .clicked()
                        {
                            action = Some(QuizCardAction::TryAgain);
                        }
                        ui.add_space(6.0);
                        if button(
                            ui,
                            pal,
                            "Show answer",
                            None,
                            ButtonKind::Secondary,
                            !attempt.pending,
                            0.0,
                        )
                        .clicked()
                        {
                            action = Some(QuizCardAction::ShowAnswer);
                        }
                    });
                }
                Some(QuizVerdict::Wrong) => {
                    review_answer_ui(ui, pal, zoom, q, false);
                }
                None if q.revealed => {
                    review_answer_ui(ui, pal, zoom, q, false);
                }
                None if q.user_answer.is_some() => {
                    review_answer_ui(ui, pal, zoom, q, false);
                    if attempt.pending {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Checking your answer…")
                                .font(fonts::ui(11.5))
                                .color(pal.muted),
                        );
                    }
                }
                None => {
                    // Fresh question or retry after a wrong answer.
                    ui.add_space(8.0);
                    if q.options.is_empty() {
                        Frame::NONE
                            .fill(pal.input_bg)
                            .stroke(Stroke::new(1.0, pal.hairline_soft))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::same(8))
                            .show(ui, |ui| {
                                ui.add(
                                    TextEdit::singleline(&mut input.text)
                                        .id(egui::Id::unique((
                                            "jpdf-quiz-input",
                                            &attempt.id,
                                            &q.id,
                                        )))
                                        .font(fonts::ui(13.0))
                                        .text_color(pal.ink)
                                        .hint_text(
                                            RichText::new("Type your answer").color(pal.muted),
                                        )
                                        .desired_width(f32::INFINITY)
                                        .frame(Frame::NONE),
                                );
                            });
                    } else {
                        let multiple = q.multiple;
                        for (option_index, option) in q.options.iter().enumerate() {
                            let selected =
                                input.selected.get(option_index).copied().unwrap_or(false);
                            if option_row(ui, pal, option, selected).clicked() && !attempt.pending {
                                if multiple {
                                    if option_index < input.selected.len() {
                                        input.selected[option_index] = !selected;
                                    }
                                } else {
                                    input.selected.fill(false);
                                    if option_index < input.selected.len() {
                                        input.selected[option_index] = true;
                                    }
                                }
                            }
                            ui.add_space(4.0);
                        }
                        if multiple {
                            ui.label(
                                RichText::new("Select all that apply.")
                                    .font(fonts::ui(11.5))
                                    .color(pal.muted),
                            );
                            ui.add_space(4.0);
                        }
                    }
                    ui.add_space(8.0);
                    let can_submit = !attempt.pending && input.answer_text(q).is_some();
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(
                                ui,
                                pal,
                                "Submit",
                                None,
                                ButtonKind::Primary,
                                can_submit,
                                0.0,
                            )
                            .clicked()
                            {
                                action = Some(QuizCardAction::Submit);
                            }
                        });
                    });
                }
            }
            if !attempt.pending
                && let Some(error) = attempt.last_error.as_deref()
            {
                ui.add_space(6.0);
                ui.add(
                    Label::new(RichText::new(error).font(fonts::ui(12.0)).color(pal.danger)).wrap(),
                );
            }
        }
        ui.add_space(10.0);
        let (can_previous, can_next, can_finish) = if finished {
            (current_index > 0, current_index + 1 < total, false)
        } else if review {
            (
                current_index > 0 && !attempt.pending,
                current_index + 1 < total && !attempt.pending,
                true,
            )
        } else {
            let resolved = q.resolved();
            (
                current_index > 0 && !attempt.pending,
                !attempt.pending && resolved,
                true,
            )
        };
        let footer = quiz_footer(ui, pal, finished, can_previous, can_next, can_finish);
        if footer.is_some() {
            action = footer;
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::workflow::{PresentationSlide, QuizAttemptStatus, QuizQuestion, QuizSetup};
    use crate::theme;

    #[test]
    fn workflow_cards_render_in_both_themes() {
        let deck = Arc::new(PresentationDeck {
            id: "deck-1".to_string(),
            title: "Cell cycle".to_string(),
            document_path: r"C:\Books\Bio.pdf".to_string(),
            document_title: "Bio".to_string(),
            slides: vec![
                PresentationSlide {
                    title: Some("Interphase".to_string()),
                    explanation: "The cell grows and copies its DNA.".to_string(),
                    page: 12,
                    overlays: Vec::new(),
                    focus: None,
                },
                PresentationSlide {
                    title: None,
                    explanation: "Mitosis follows.".to_string(),
                    page: 13,
                    overlays: Vec::new(),
                    focus: None,
                },
            ],
            created_at: 1,
        });
        let setup = QuizSetup {
            id: "quiz-1".to_string(),
            conversation_id: "conv".to_string(),
            title: "Cell cycle quiz".to_string(),
            scope: "Pages 12-14, mitosis.".to_string(),
            instructions: "Short answers.".to_string(),
            created_at: 2,
        };
        let attempt = QuizAttempt {
            id: "attempt-1".to_string(),
            quiz_id: "quiz-1".to_string(),
            conversation_id: "conv".to_string(),
            created_at: 3,
            status: QuizAttemptStatus::Active,
            questions: vec![QuizQuestion {
                id: "q1".to_string(),
                prompt: "Which phase copies DNA?".to_string(),
                answer: "S phase".to_string(),
                explanation: String::new(),
                options: vec!["G1".to_string(), "S".to_string(), "M".to_string()],
                multiple: false,
                images: Vec::new(),
                user_answer: None,
                verdict: None,
                feedback: None,
                revealed: false,
                attempts: 0,
            }],
            current: 0,
            pending: false,
            last_error: None,
        };
        let progress = PresentationProgress {
            slide: 1,
            done: false,
        };
        for dark in [false, true] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let pal = theme::palette(dark);
            let mut input = QuizInputDraft::default();
            let mut textures = ai_ui::ImageTextureCache::default();
            let mut seen = Vec::new();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(820.0, 1200.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                ui.set_width(780.0);
                ui.vertical(|ui| {
                    if let Some(action) =
                        presentation_card_ui(ui, &pal, 1.0, 780.0, &deck, &progress)
                    {
                        seen.push(format!("presentation:{action:?}"));
                    }
                    ui.add_space(8.0);
                    if let Some(action) = quiz_setup_card_ui(ui, &pal, 1.0, 780.0, &setup) {
                        seen.push(format!("setup:{action:?}"));
                    }
                    ui.add_space(8.0);
                    if let Some(action) = quiz_attempt_card_ui(
                        ui,
                        &pal,
                        &ctx,
                        1.0,
                        780.0,
                        &attempt,
                        Some(&setup),
                        &mut input,
                        &mut textures,
                    ) {
                        seen.push(format!("attempt:{action:?}"));
                    }
                });
            });
            output.textures_delta.clear();
            assert!(seen.is_empty(), "no card should be clicked: {seen:?}");
            assert!(!output.shapes.is_empty());
        }
    }
}

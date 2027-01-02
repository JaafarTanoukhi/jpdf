//! The scoped document agent loop: stream a Responses turn, execute requested
//! PDF tools through the UI/PDF worker, feed results back, and stop when the
//! model answers or the user cancels.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use serde_json::Value;

use super::chatgpt::{self, ChatGptEndpoints};
use super::models::ProviderId;
use super::responses::{
    self, FileAttachment, ImageAttachment, ProviderError, ProviderErrorKind, RequestConfig,
    StreamEvent,
};
use super::store::CredentialStore;
use super::tools::{self, ToolReply, ToolSpec};
use super::workflow::WorkflowKind;
use crate::http::CancelToken;

#[derive(Clone, Debug)]
pub struct UserInput {
    pub text: String,
    pub images: Vec<ImageAttachment>,
    pub files: Vec<FileAttachment>,
}

/// A message the user sends while the current turn is still running. The agent
/// appends it to history at the next safe model-step boundary.
#[derive(Clone, Debug)]
pub struct SteerMessage {
    pub id: u64,
    pub input: UserInput,
    /// Explicit workflow mention selected when the steer was sent.
    pub workflow: Option<WorkflowKind>,
}

/// Complete model runtime configuration for a workflow mode, used when a
/// mid-turn steer switches the active turn into `@presentation` or `@quiz`.
#[derive(Clone)]
pub struct WorkflowSetup {
    pub instructions: String,
    pub tools: Vec<ToolSpec>,
}

#[derive(Clone)]
pub struct AgentWorkflows {
    pub presentation: WorkflowSetup,
    pub quiz: WorkflowSetup,
}

pub struct AgentBackend {
    pub provider: ProviderId,
    pub model: String,
    pub context_window: Option<u32>,
    /// Empty means Auto (omit `reasoning.effort`).
    pub reasoning_effort: String,
    pub store: CredentialStore,
    /// None uses OpenAI's published discovery endpoints; tests pass local ones.
    pub chatgpt_endpoints: Option<ChatGptEndpoints>,
    /// Tests point OpenCode Go requests at a local mock server.
    pub go_url_override: Option<String>,
}

pub struct AgentJob {
    pub turn_id: u64,
    pub conversation_id: String,
    pub backend: AgentBackend,
    pub session_id: String,
    pub instructions: String,
    pub supports_images: bool,
    /// Offer the first-turn-only conversation title tool.
    pub suggest_title: bool,
    /// Workflow-specific tools offered for this turn in addition to the base
    /// PDF tool catalog.
    pub extra_tools: Vec<ToolSpec>,
    /// Offer only the read-only PDF tools (workflow and quiz turns never touch
    /// the user's live viewer or saved marks).
    pub read_only_pdf_tools: bool,
    pub history: Vec<Value>,
    pub user_input: Option<UserInput>,
    /// Mid-turn steering inbox (visible turns only); checked at step boundaries.
    pub steer_rx: Option<Receiver<SteerMessage>>,
    /// Runtime configurations a steering mention can switch to.
    pub workflows: Option<AgentWorkflows>,
    pub cancel: CancelToken,
    pub events: Sender<AgentEvent>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

pub enum AgentEvent {
    HistoryUpdated {
        conversation_id: String,
        turn_id: u64,
        history: Vec<Value>,
    },
    TextDelta {
        conversation_id: String,
        turn_id: u64,
        delta: String,
    },
    ReasoningDelta {
        conversation_id: String,
        turn_id: u64,
        delta: String,
    },
    ToolStarted {
        conversation_id: String,
        turn_id: u64,
        call_id: String,
        name: String,
    },
    ToolArgsDelta {
        conversation_id: String,
        turn_id: u64,
        call_id: String,
        delta: String,
    },
    ToolRequest {
        conversation_id: String,
        turn_id: u64,
        call_id: String,
        name: String,
        arguments: Value,
        page_budget: usize,
        parallel_pdf: bool,
        reply: Sender<ToolReply>,
    },
    ToolFinished {
        conversation_id: String,
        turn_id: u64,
        call_id: String,
        name: String,
        summary: String,
        is_error: bool,
    },
    TitleSuggested {
        conversation_id: String,
        turn_id: u64,
        title: String,
    },
    SteerConsumed {
        conversation_id: String,
        turn_id: u64,
        steer_id: u64,
        workflow: Option<WorkflowKind>,
    },
    Completed {
        conversation_id: String,
        turn_id: u64,
    },
    Failed {
        conversation_id: String,
        turn_id: u64,
        message: String,
        kind: ProviderErrorKind,
        retryable: bool,
    },
    Cancelled {
        conversation_id: String,
        turn_id: u64,
    },
}

struct EventSink<'a> {
    conversation_id: &'a str,
    turn_id: u64,
    events: &'a Sender<AgentEvent>,
    wake: &'a Arc<dyn Fn() + Send + Sync>,
}

impl EventSink<'_> {
    fn send(&self, event: AgentEvent) -> bool {
        let ok = self.events.send(event).is_ok();
        (self.wake)();
        ok
    }

    fn history(&self, history: &[Value]) -> bool {
        self.send(AgentEvent::HistoryUpdated {
            conversation_id: self.conversation_id.to_string(),
            turn_id: self.turn_id,
            history: history.to_vec(),
        })
    }

    fn completed(&self) -> bool {
        self.send(AgentEvent::Completed {
            conversation_id: self.conversation_id.to_string(),
            turn_id: self.turn_id,
        })
    }

    fn cancelled(&self) -> bool {
        self.send(AgentEvent::Cancelled {
            conversation_id: self.conversation_id.to_string(),
            turn_id: self.turn_id,
        })
    }

    fn failed(&self, error: &ProviderError) -> bool {
        self.send(AgentEvent::Failed {
            conversation_id: self.conversation_id.to_string(),
            turn_id: self.turn_id,
            message: error.message.clone(),
            kind: error.kind,
            retryable: error.retryable,
        })
    }
}

fn auth_failure(message: String) -> ProviderError {
    let lower = message.to_ascii_lowercase();
    let retryable = lower.contains("couldn't reach")
        || lower.contains("temporarily unavailable")
        || lower.contains("try again shortly")
        || lower.contains("can't refresh yet");
    let kind = if retryable {
        ProviderErrorKind::Server
    } else {
        ProviderErrorKind::Auth
    };
    ProviderError {
        kind,
        message,
        code: None,
        retryable,
    }
}

fn resolve_request(
    backend: &AgentBackend,
    session_id: &str,
) -> Result<RequestConfig, ProviderError> {
    match backend.provider {
        ProviderId::ChatGpt => {
            let endpoints = match backend.chatgpt_endpoints.clone() {
                Some(endpoints) => endpoints,
                None => ChatGptEndpoints::production().map_err(auth_failure)?,
            };
            let token = chatgpt::access_token_with(&backend.store, &endpoints, None)
                .map_err(auth_failure)?;
            Ok(responses::request_config(
                ProviderId::ChatGpt,
                &token,
                Some(&endpoints),
                session_id,
            ))
        }
        ProviderId::OpenCodeGo => {
            let secrets = backend.store.load().map_err(auth_failure)?;
            let key = secrets
                .go_api_key
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| {
                    auth_failure(
                        "OpenCode Go isn't connected. Add a personal API key in Settings → AI."
                            .to_string(),
                    )
                })?;
            let mut config =
                responses::request_config(ProviderId::OpenCodeGo, &key, None, session_id);
            if let Some(url) = backend.go_url_override.as_ref() {
                config.url = url.clone();
            }
            Ok(config)
        }
    }
}

fn summarize_result(reply: &ToolReply) -> String {
    let mut text: String = reply
        .result
        .text
        .split_whitespace()
        .flat_map(|word| word.chars().chain(std::iter::once(' ')))
        .take(222)
        .collect();
    if let Some((end, _)) = text.trim_end().char_indices().nth(220) {
        text.truncate(end);
        text.push('…');
    } else if text.ends_with(' ') {
        text.pop();
    }
    if !reply.result.images.is_empty() {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.push_str(&format!(
            "{} image{}",
            reply.result.images.len(),
            if reply.result.images.len() == 1 {
                ""
            } else {
                "s"
            }
        ));
    }
    if text.is_empty() {
        if reply.result.is_error {
            "Tool failed".to_string()
        } else {
            "Done".to_string()
        }
    } else {
        text
    }
}

const MAX_PARALLEL_TOOLS: usize = 4;

// A full chapter must leave space for other results in the same response.
// Return unused reservations as each tool finishes.
fn result_reserve(name: &str) -> usize {
    match name {
        "get_page_text" => 0,
        "get_page_layout" | "get_outline" | "lookup_reference" | "open_web_pdf"
        | "read_web_page" => 32_000,
        "web_search" | "get_marks" | "search_document" => 8_192,
        "render_page" | "render_region" | "show_pdf_image" | "show_web_image" => 4_608,
        _ => 512,
    }
}

fn local_pdf_read(name: &str) -> bool {
    matches!(
        name,
        "get_page_text"
            | "get_page_layout"
            | "search_document"
            | "get_outline"
            | "show_pdf_image"
            | "render_page"
            | "render_region"
    )
}

// Explicit allowlist: mutations, workflow steps and large external PDF
// downloads each wait for all preceding reads to finish.
fn read_batch_len(calls: &[responses::ToolCallRequest]) -> usize {
    calls
        .iter()
        .take(MAX_PARALLEL_TOOLS)
        .take_while(|call| {
            local_pdf_read(&call.name)
                || matches!(
                    call.name.as_str(),
                    "list_open_documents"
                        | "get_document_info"
                        | "get_marks"
                        | "get_selection"
                        | "web_search"
                        | "read_web_page"
                        | "lookup_reference"
                        | "show_web_image"
                )
        })
        .count()
        .max(1)
}

fn start_tool_call(
    call: &responses::ToolCallRequest,
    available: &HashSet<&'static str>,
    page_budget: usize,
    parallel_pdf: bool,
    sink: &EventSink<'_>,
) -> Result<Receiver<ToolReply>, ToolReply> {
    let name = call.name.as_str();
    if !available.contains(name) {
        return Err(ToolReply::error(format!(
            "The tool \"{name}\" isn't available for this conversation or model."
        )));
    }
    let arguments_json: Value = match serde_json::from_str::<Value>(&call.arguments) {
        Ok(value) if value.is_object() => value,
        Ok(_) | Err(_) => {
            return Err(ToolReply::error(format!(
                "The tool call \"{name}\" had invalid JSON arguments."
            )));
        }
    };
    let (reply_tx, reply_rx) = mpsc::channel::<ToolReply>();
    if !sink.send(AgentEvent::ToolRequest {
        conversation_id: sink.conversation_id.to_string(),
        turn_id: sink.turn_id,
        call_id: call.call_id.clone(),
        name: name.to_string(),
        arguments: arguments_json,
        page_budget,
        parallel_pdf,
        reply: reply_tx,
    }) {
        return Err(ToolReply::error("The conversation is closed."));
    }
    Ok(reply_rx)
}

fn finish_tool_call(
    call: &responses::ToolCallRequest,
    pending: Result<Receiver<ToolReply>, ToolReply>,
    cancel: &CancelToken,
    sink: &EventSink<'_>,
) -> Result<ToolReply, ()> {
    let name = call.name.as_str();
    let reply = match pending {
        Err(reply) => reply,
        Ok(reply_rx) => loop {
            if cancel.is_cancelled() {
                return Err(());
            }
            match reply_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(reply) => break reply,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    if cancel.is_cancelled() {
                        return Err(());
                    }
                    break ToolReply::error(format!("The tool \"{name}\" was cancelled."));
                }
            }
        },
    };
    sink.send(AgentEvent::ToolFinished {
        conversation_id: sink.conversation_id.to_string(),
        turn_id: sink.turn_id,
        call_id: call.call_id.clone(),
        name: name.to_string(),
        summary: summarize_result(&reply),
        is_error: reply.result.is_error,
    });
    Ok(reply)
}

/// Ask the model for a title when its first turn finished without calling the
/// hidden title tool. Uses a small separate request so it cannot pollute the
/// conversation history or show up as another visible turn.
fn request_fallback_title(
    backend: &AgentBackend,
    session_id: &str,
    user_request: &str,
    cancel: &CancelToken,
) -> Option<String> {
    if cancel.is_cancelled() {
        return None;
    }
    let config = resolve_request(backend, session_id).ok()?;
    let instructions = "Create a short 3-6 word title for a conversation that starts with the user's request below. Call set_conversation_title once with the title and nothing else. Do not answer the request.";
    let input = vec![serde_json::json!({
        "role": "user",
        "content": format!("User request: {user_request}")
    })];
    let tools = [tools::title_tool_spec()];
    let body = responses::build_request_body(
        backend.provider,
        &backend.model,
        instructions,
        input,
        &tools,
        None,
    );
    let response =
        responses::stream_response(backend.provider, &config, &body, cancel, &mut |_| {}).ok()?;
    let mut output_items = responses::response_output_items(&response);
    let mut calls = responses::response_tool_calls(&response);
    calls.extend(responses::extract_dsml_output_tool_calls(&mut output_items));
    if let Some(call) = calls
        .iter()
        .find(|call| call.name == tools::TITLE_TOOL_NAME)
    {
        return tools::parse_title_tool_arguments(&call.arguments);
    }
    tools::sanitize_generated_title(&responses::response_text(&response))
}

fn append_pending_steers(
    steer_rx: &Option<Receiver<SteerMessage>>,
    history: &mut Vec<Value>,
    sink: &EventSink<'_>,
    instructions: &mut String,
    tool_specs: &mut Vec<ToolSpec>,
    available: &mut HashSet<&'static str>,
    workflows: Option<&AgentWorkflows>,
) -> bool {
    let Some(rx) = steer_rx else {
        return false;
    };
    let mut added = false;
    while let Ok(steer) = rx.try_recv() {
        if let Some(kind) = steer.workflow
            && let Some(workflows) = workflows
        {
            let setup = match kind {
                WorkflowKind::Presentation => &workflows.presentation,
                WorkflowKind::Quiz => &workflows.quiz,
            };
            *instructions = setup.instructions.clone();
            *tool_specs = setup.tools.clone();
            *available = tool_specs.iter().map(|tool| tool.name).collect();
        }
        history.push(super::workflow::steer_user_history_item());
        history.push(responses::user_input_item(
            &steer.input.text,
            &steer.input.images,
            &steer.input.files,
        ));
        let _ = sink.send(AgentEvent::SteerConsumed {
            conversation_id: sink.conversation_id.to_string(),
            turn_id: sink.turn_id,
            steer_id: steer.id,
            workflow: steer.workflow,
        });
        added = true;
    }
    if added {
        let _ = sink.history(history);
    }
    added
}

/// Run one user turn to completion on a background thread.
pub fn run(job: AgentJob) {
    let AgentJob {
        turn_id,
        conversation_id,
        backend,
        session_id,
        mut instructions,
        supports_images,
        suggest_title,
        extra_tools,
        read_only_pdf_tools,
        mut history,
        user_input,
        steer_rx,
        workflows,
        cancel,
        events,
        wake,
    } = job;
    let sink = EventSink {
        conversation_id: &conversation_id,
        turn_id,
        events: &events,
        wake: &wake,
    };

    let title_context = user_input.as_ref().map(|input| {
        let mut parts = Vec::new();
        if !input.text.trim().is_empty() {
            parts.push(input.text.trim().to_string());
        }
        for file in &input.files {
            parts.push(format!("Attached file: {}", file.name));
        }
        if parts.is_empty() && !input.images.is_empty() {
            parts.push("Attached image in a PDF reader.".to_string());
        }
        parts.join("\n")
    });
    if let Some(input) = user_input {
        history.push(responses::user_input_item(
            &input.text,
            &input.images,
            &input.files,
        ));
        if !sink.history(&history) {
            return;
        }
    }

    let mut tool_specs = if read_only_pdf_tools {
        tools::read_only_tool_specs(supports_images)
    } else {
        tools::tool_specs(supports_images)
    };
    tool_specs.extend(extra_tools);
    if suggest_title {
        tool_specs.push(tools::title_tool_spec());
    }
    let mut available: HashSet<&'static str> = tool_specs.iter().map(|tool| tool.name).collect();
    let mut title_emitted = false;

    loop {
        if cancel.is_cancelled() {
            sink.cancelled();
            return;
        }
        let _ = append_pending_steers(
            &steer_rx,
            &mut history,
            &sink,
            &mut instructions,
            &mut tool_specs,
            &mut available,
            workflows.as_ref(),
        );
        let config = match resolve_request(&backend, &session_id) {
            Ok(config) => config,
            Err(error) => {
                sink.failed(&error);
                return;
            }
        };
        let budget = responses::history_budget(backend.context_window, &instructions, &tool_specs);
        let input_for_request =
            responses::prepare_input_with_budget(&history, supports_images, budget);
        if responses::input_size(&input_for_request) > budget {
            sink.failed(&ProviderError {
                kind: ProviderErrorKind::Generic,
                message: "This turn is too large for the model. Try a shorter request or smaller attachments.".into(),
                code: None,
                retryable: false,
            });
            return;
        }
        let page_room = responses::page_read_budget(&input_for_request, budget);
        let body = responses::build_request_body(
            backend.provider,
            &backend.model,
            &instructions,
            input_for_request,
            &tool_specs,
            (!backend.reasoning_effort.is_empty()).then_some(backend.reasoning_effort.as_str()),
        );
        let mut text_acc = String::new();
        let mut reasoning_acc = String::new();
        let mut send_failed = false;
        let mut hidden_tool_calls: HashSet<String> = HashSet::new();
        let response =
            responses::stream_response(backend.provider, &config, &body, &cancel, &mut |event| {
                if send_failed {
                    return;
                }
                match event {
                    StreamEvent::TextDelta(delta) => {
                        text_acc.push_str(&delta);
                        send_failed |= !sink.send(AgentEvent::TextDelta {
                            conversation_id: conversation_id.clone(),
                            turn_id,
                            delta,
                        });
                    }
                    StreamEvent::ReasoningDelta(delta) => {
                        reasoning_acc.push_str(&delta);
                        send_failed |= !sink.send(AgentEvent::ReasoningDelta {
                            conversation_id: conversation_id.clone(),
                            turn_id,
                            delta,
                        });
                    }
                    StreamEvent::ToolCallStarted { call_id, name } => {
                        if name == tools::TITLE_TOOL_NAME || tools::is_hidden_tool(&name) {
                            hidden_tool_calls.insert(call_id);
                            return;
                        }
                        send_failed |= !sink.send(AgentEvent::ToolStarted {
                            conversation_id: conversation_id.clone(),
                            turn_id,
                            call_id,
                            name,
                        });
                    }
                    StreamEvent::ToolCallArgsDelta { call_id, delta } => {
                        if hidden_tool_calls.contains(&call_id) {
                            return;
                        }
                        send_failed |= !sink.send(AgentEvent::ToolArgsDelta {
                            conversation_id: conversation_id.clone(),
                            turn_id,
                            call_id,
                            delta,
                        });
                    }
                    StreamEvent::Completed { .. } => {}
                }
            });
        drop(body);
        if send_failed {
            return;
        }
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let cancelled = error.kind == ProviderErrorKind::Cancelled || cancel.is_cancelled();
                if !text_acc.is_empty() {
                    history.push(responses::assistant_partial_item(&text_acc));
                    if !sink.history(&history) {
                        return;
                    }
                }
                if cancelled {
                    sink.cancelled();
                } else {
                    sink.failed(&error);
                }
                return;
            }
        };

        let mut output_items = responses::response_output_items(&response);
        if output_items.is_empty() {
            let text = responses::response_text(&response);
            if !text.is_empty() {
                output_items.push(responses::assistant_partial_item(&text));
            }
        }
        let mut tool_calls = responses::response_tool_calls(&response);
        tool_calls.extend(responses::extract_dsml_output_tool_calls(&mut output_items));
        let mut page_room = page_room
            .saturating_sub(responses::input_size(&output_items))
            .saturating_sub(tool_calls.len() * 128);
        history.extend(output_items);
        if !sink.history(&history) {
            return;
        }
        if tool_calls.is_empty() {
            if append_pending_steers(
                &steer_rx,
                &mut history,
                &sink,
                &mut instructions,
                &mut tool_specs,
                &mut available,
                workflows.as_ref(),
            ) {
                continue;
            }
            if suggest_title && !title_emitted && !cancel.is_cancelled() {
                let context = title_context
                    .as_deref()
                    .filter(|text| !text.is_empty())
                    .unwrap_or("New conversation");
                if let Some(title) = request_fallback_title(&backend, &session_id, context, &cancel)
                {
                    let _ = sink.send(AgentEvent::TitleSuggested {
                        conversation_id: conversation_id.clone(),
                        turn_id,
                        title,
                    });
                }
            }
            sink.completed();
            return;
        }
        let mut cancelled_during_tools = false;
        let mut pending = VecDeque::new();
        let mut page_reads = tool_calls
            .iter()
            .filter(|call| call.name == "get_page_text")
            .count();
        let mut reserved: usize = tool_calls
            .iter()
            .map(|call| result_reserve(&call.name))
            .sum();
        for (index, call) in tool_calls.iter().enumerate() {
            if cancel.is_cancelled() {
                cancelled_during_tools = true;
            }
            let reply = if cancelled_during_tools {
                ToolReply::error("Cancelled by the user.")
            } else if suggest_title && call.name == tools::TITLE_TOOL_NAME {
                match tools::parse_title_tool_arguments(&call.arguments) {
                    Some(title) => {
                        if sink.send(AgentEvent::TitleSuggested {
                            conversation_id: conversation_id.clone(),
                            turn_id,
                            title,
                        }) {
                            title_emitted = true;
                        }
                        ToolReply::text("Conversation title recorded.")
                    }
                    None => ToolReply::error(
                        "set_conversation_title needs a non-empty \"title\" string.",
                    ),
                }
            } else {
                // Dispatch the whole read group before waiting. Consume in
                // request order even if the network finishes out of order.
                if pending.is_empty() {
                    let count = read_batch_len(&tool_calls[index..]);
                    let batch = &tool_calls[index..index + count];
                    let mut local = batch.iter().filter(|c| local_pdf_read(&c.name)).count();
                    let share =
                        page_room.saturating_sub(reserved.min(page_room / 2)) / page_reads.max(1);
                    for next in batch {
                        if local_pdf_read(&next.name) {
                            local -= 1;
                        }
                        pending.push_back(start_tool_call(
                            next,
                            &available,
                            share,
                            local > 0,
                            &sink,
                        ));
                    }
                }
                match finish_tool_call(call, pending.pop_front().unwrap(), &cancel, &sink) {
                    Ok(reply) => reply,
                    Err(()) => {
                        cancelled_during_tools = true;
                        ToolReply::error("Cancelled by the user.")
                    }
                }
            };
            reserved -= result_reserve(&call.name);
            if call.name == "get_page_text" {
                page_reads -= 1;
            }
            let output = responses::function_call_output_item(&call.call_id, &reply.result);
            page_room =
                page_room.saturating_sub(responses::input_size(std::slice::from_ref(&output)));
            history.push(output);
            if tools::is_visual_tool(&call.name)
                && !reply.result.is_error
                && !reply.result.images.is_empty()
            {
                let arguments: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
                let (caption, source) = tools::visual_image_metadata(&call.name, &arguments);
                history.push(super::workflow::ai_image_history_item(
                    &call.call_id,
                    caption.as_deref(),
                    source.as_deref(),
                ));
            }
            // If cancel arrived while the tool was running, answer the remaining calls too.
            if cancel.is_cancelled() {
                cancelled_during_tools = true;
                for remaining in &tool_calls[index + 1..] {
                    let cancelled = ToolReply::error("Cancelled by the user.");
                    history.push(responses::function_call_output_item(
                        &remaining.call_id,
                        &cancelled.result,
                    ));
                }
                break;
            }
        }
        if !sink.history(&history) {
            return;
        }
        if cancelled_during_tools || cancel.is_cancelled() {
            sink.cancelled();
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::store::{ChatGptProfile, ProfileStatus};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Instant;

    struct MockServer {
        url: String,
        bodies: Arc<std::sync::Mutex<Vec<String>>>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(responses: Vec<String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
            let addr = listener.local_addr().unwrap();
            let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = Arc::clone(&bodies);
            let handle = std::thread::spawn(move || {
                for response in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&raw).to_string();
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let header_end = raw
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .map(|i| i + 4)
                        .unwrap_or(raw.len());
                    while raw.len() < header_end + content_length {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
                    recorded.lock().unwrap().push(body);
                    let response_head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    );
                    let _ = stream.write_all(response_head.as_bytes());
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                url: format!("http://{addr}/responses"),
                bodies,
                handle: Some(handle),
            }
        }

        fn finish(mut self) -> Vec<String> {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }

            self.bodies.lock().unwrap().clone()
        }
    }

    fn sse_completed(response: Value) -> String {
        let events = [
            serde_json::json!({"type":"response.created","response":{"id":"resp","status":"in_progress","output":[]}}),
            serde_json::json!({"type":"response.completed","response":response}),
        ];
        let mut text = String::new();
        for event in events {
            text.push_str(&format!(
                "event: {}\ndata: {}\n\n",
                event["type"].as_str().unwrap(),
                event
            ));
        }
        text
    }

    fn temp_store(name: &str) -> (CredentialStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "jpdf-agent-{name}-{}-{}",
            std::process::id(),
            crate::ai::util::now_unix_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = CredentialStore::new(&dir);
        store
            .update(|secrets| {
                secrets.go_api_key = Some("oc_sk_test".to_string());
                Ok(())
            })
            .unwrap();
        (store, dir)
    }

    #[test]
    fn tool_call_round_trips_and_completes_go_responses() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "get_page_text", "arguments": "{\"page\":2}"},
                {"type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "get_page_text", "arguments": "{\"start_page\":3,\"end_page\":100}"},
                {"type": "function_call", "id": "fc_3", "call_id": "call_3", "name": "navigate_to_page", "arguments": "{\"page\":2}"}
            ],
            "usage": {"total_tokens": 10}
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_2",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Page 2 explains it."}]}
            ],
            "usage": {"total_tokens": 20}
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("roundtrip");
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let job = AgentJob {
            turn_id: 1,
            conversation_id: "conv".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: "max".to_string(),
                context_window: Some(128_000),
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: true,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Explain page 2".to_string(),
                images: Vec::new(),
                files: vec![FileAttachment {
                    name: "notes.txt".to_string(),
                    kind: "Text".to_string(),
                    detail: "10 B".to_string(),
                    text: "extra notes".into(),
                }],
            }),
            steer_rx: None,
            workflows: None,
            cancel,
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut requested = false;
        let mut waiting = None;
        let mut reads_finished = 0;
        let mut completed = false;
        let mut last_history: Vec<Value> = Vec::new();
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest {
                    call_id,
                    name,
                    arguments,
                    page_budget,
                    parallel_pdf,
                    reply,
                    ..
                }) => {
                    if call_id == "call_2" {
                        assert_eq!(arguments["end_page"], 100);
                        assert!(!parallel_pdf);
                        assert!(page_budget > 24_000 && page_budget < 155_000);
                        reply.send(ToolReply::text("Pages 3 through 100")).unwrap();
                        let (first, budget): (Sender<ToolReply>, usize) = waiting.take().unwrap();
                        assert_eq!(budget, page_budget);
                        first
                            .send(ToolReply::text("Page 2 text: nested fractions."))
                            .unwrap();
                        continue;
                    }
                    if call_id == "call_3" {
                        assert_eq!(reads_finished, 2);
                        assert_eq!(name, "navigate_to_page");
                        reply.send(ToolReply::text("Page 2")).unwrap();
                        continue;
                    }
                    assert_eq!(call_id, "call_1");
                    assert_eq!(name, "get_page_text");
                    assert_eq!(arguments["page"], 2);
                    requested = true;
                    assert!(parallel_pdf);
                    waiting = Some((reply, page_budget));
                }
                Ok(AgentEvent::ToolFinished { name, .. }) if name == "get_page_text" => {
                    reads_finished += 1
                }
                Ok(AgentEvent::HistoryUpdated { history, .. }) => {
                    last_history = history;
                }
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(waiting);
        worker.join().unwrap();
        assert!(requested, "agent should request the PDF tool");
        assert!(completed, "agent should complete its answer");
        assert!(
            last_history
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str)
                    == Some("function_call_output")
                    && item.get("output").and_then(Value::as_str)
                        == Some("Page 2 text: nested fractions.")),
            "history: {last_history:?}"
        );
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let first_body: Value = serde_json::from_str(&bodies[0]).unwrap();
        assert!(first_body["tools"].is_array());
        assert_eq!(first_body["store"], false);
        assert_eq!(first_body["stream"], true);
        assert_eq!(first_body["reasoning"]["effort"], "max");
        assert_eq!(first_body["input"][0]["role"], "user");
        assert!(
            first_body["input"][0]["content"]
                .as_array()
                .is_some_and(|parts| {
                    parts.iter().any(|part| {
                        part["type"] == "input_text"
                            && part["text"].as_str().is_some_and(|text| {
                                text == "Attached file \"notes.txt\" (Text · 10 B):\nextra notes"
                            })
                    })
                })
        );
        let second_body: Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(second_body["input"].as_array().unwrap().len(), 7);
        for i in 1..=3 {
            assert_eq!(second_body["input"][i + 3]["type"], "function_call_output");
            assert_eq!(second_body["input"][i + 3]["call_id"], format!("call_{i}"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn read_groups_are_bounded_and_stop_at_actions() {
        let call = |name: &str| responses::ToolCallRequest {
            call_id: "test".into(),
            name: name.into(),
            arguments: "{}".into(),
        };
        assert_eq!(read_batch_len(&vec![call("web_search"); 8]), 4);
        for action in [
            "navigate_to_page",
            "add_note",
            "add_highlight",
            "presentation_start",
            "quiz_create",
            "unknown",
        ] {
            let calls = [
                call("read_web_page"),
                call("render_page"),
                call(action),
                call("get_page_text"),
            ];
            assert_eq!(read_batch_len(&calls), 2);
            assert_eq!(read_batch_len(&calls[2..]), 1);
        }
    }

    #[test]
    fn tool_loops_continue_past_old_step_limits_until_the_model_finishes() {
        let mut responses = Vec::new();
        for _ in 0..22 {
            responses.push(sse_completed(serde_json::json!({
                "id": "resp_tool",
                "status": "completed",
                "output": [
                    {"type": "function_call", "id": "fc_n", "call_id": "call_n", "name": "get_outline", "arguments": "{}"}
                ]
            })));
        }
        responses.push(sse_completed(serde_json::json!({
            "id": "resp_final",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_done", "role": "assistant", "content": [{"type": "output_text", "text": "Done after reading everything."}]}
            ]
        })));
        let server = MockServer::start(responses);
        let (store, dir) = temp_store("many_rounds");
        let (tx, rx) = mpsc::channel();
        let job = AgentJob {
            turn_id: 9,
            conversation_id: "conv_many".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: false,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: true,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Read everything".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut tool_requests = 0usize;
        let mut completed = false;
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest { reply, .. }) => {
                    tool_requests += 1;
                    reply.send(ToolReply::text("outline")).unwrap();
                }
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed, "agent should finish without a tool-round cap");
        assert_eq!(tool_requests, 22);
        let bodies = server.finish();
        assert_eq!(bodies.len(), 23);
        for body in &bodies {
            let parsed: Value = serde_json::from_str(body).unwrap();
            assert!(
                parsed["tools"]
                    .as_array()
                    .is_some_and(|tools| !tools.is_empty()),
                "tools must stay available on every request: {parsed}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn steer_message_lands_between_tool_rounds() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_steer_1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_s", "call_id": "call_s", "name": "get_outline", "arguments": "{}"}
            ]
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_steer_2",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_s", "role": "assistant", "content": [{"type": "output_text", "text": "Switched focus."}]}
            ]
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("steer");
        let (tx, rx) = mpsc::channel();
        let (steer_tx, steer_rx) = mpsc::channel();
        let job = AgentJob {
            turn_id: 10,
            conversation_id: "conv_steer".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: false,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: true,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Explain the book.".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: Some(steer_rx),
            workflows: None,
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut consumed = None;
        let mut completed = false;
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest { reply, .. }) => {
                    steer_tx
                        .send(SteerMessage {
                            id: 7,
                            input: UserInput {
                                text: "Focus on chapter 2 instead.".to_string(),
                                images: Vec::new(),
                                files: Vec::new(),
                            },
                            workflow: None,
                        })
                        .unwrap();
                    reply.send(ToolReply::text("outline")).unwrap();
                }
                Ok(AgentEvent::SteerConsumed { steer_id, .. }) => consumed = Some(steer_id),
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed, "steered turn should finish");
        assert_eq!(consumed, Some(7));
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let second_body: Value = serde_json::from_str(&bodies[1]).unwrap();
        let input = second_body["input"].to_string();
        assert!(
            input.contains("Focus on chapter 2 instead."),
            "steer must reach the next model request: {input}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn first_turn_title_tool_emits_suggestion_and_continues_to_answer() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_t", "call_id": "call_title", "name": tools::TITLE_TOOL_NAME, "arguments": "{\"title\":\"Fractions in the proof.\"}"}
            ]
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_2",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Page 2 explains it."}]}
            ]
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("title");
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let job = AgentJob {
            turn_id: 1,
            conversation_id: "conv_title".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: format!("Be helpful.\n\n{}", tools::title_instruction()),
            supports_images: false,
            suggest_title: true,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Explain page 2".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel,
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut title = None;
        let mut completed = false;
        let mut live_tool_events = 0;
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::TitleSuggested { title: value, .. }) => title = Some(value),
                Ok(AgentEvent::ToolStarted { .. } | AgentEvent::ToolArgsDelta { .. }) => {
                    live_tool_events += 1;
                }
                Ok(AgentEvent::ToolRequest { .. }) => panic!("title tool must not hit the UI"),
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed);
        assert_eq!(title.as_deref(), Some("Fractions in the proof"));
        assert_eq!(live_tool_events, 0);
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let first_body: Value = serde_json::from_str(&bodies[0]).unwrap();
        let tools_json = first_body["tools"].to_string();
        assert!(tools_json.contains(tools::TITLE_TOOL_NAME), "{tools_json}");
        let second_body: Value = serde_json::from_str(&bodies[1]).unwrap();
        assert!(
            second_body["input"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["output"] == "Conversation title recorded.")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn first_turn_without_title_call_uses_title_followup() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "You're on page 32."}]}
            ]
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_2",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_t", "call_id": "call_title", "name": tools::TITLE_TOOL_NAME, "arguments": "{\"title\":\"Current page lookup\"}"}
            ]
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("title_followup");
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let job = AgentJob {
            turn_id: 1,
            conversation_id: "conv_title_followup".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: format!("Be helpful.\n\n{}", tools::title_instruction()),
            supports_images: false,
            suggest_title: true,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "what page am i on right now".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel,
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut title = None;
        let mut completed = false;
        let mut title_before_completed = false;
        let mut last_history: Vec<Value> = Vec::new();
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::TitleSuggested { title: value, .. }) => title = Some(value),
                Ok(AgentEvent::HistoryUpdated { history, .. }) => last_history = history,
                Ok(AgentEvent::Completed { .. }) => {
                    title_before_completed = title.is_some();
                    completed = true;
                }
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed);
        assert!(title_before_completed);
        assert_eq!(title.as_deref(), Some("Current page lookup"));
        assert!(
            !last_history.iter().any(|item| {
                item.get("name").and_then(Value::as_str) == Some(tools::TITLE_TOOL_NAME)
            }),
            "history: {last_history:?}"
        );
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let first_body: Value = serde_json::from_str(&bodies[0]).unwrap();
        assert!(
            first_body["tools"]
                .to_string()
                .contains(tools::TITLE_TOOL_NAME)
        );
        let followup: Value = serde_json::from_str(&bodies[1]).unwrap();
        assert!(
            followup["tools"]
                .to_string()
                .contains(tools::TITLE_TOOL_NAME)
        );
        let followup_input = followup["input"].to_string();
        assert!(followup_input.contains("what page am i on right now"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelled_turn_persists_synthetic_tool_outputs() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "get_outline", "arguments": "{}"},
                {"type": "function_call", "id": "fc_2", "call_id": "call_2", "name": "search_document", "arguments": "{\"query\":\"intro\"}"},
                {"type": "function_call", "id": "fc_3", "call_id": "call_3", "name": "add_note", "arguments": "{}"}
            ]
        }));
        let server = MockServer::start(vec![first]);
        let (store, dir) = temp_store("cancel");
        let (tx, rx) = mpsc::channel();
        let cancel = CancelToken::new();
        let job = AgentJob {
            turn_id: 2,
            conversation_id: "conv2".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: false,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Outline?".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel: cancel.clone(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last_history = Vec::new();
        let mut cancelled = false;
        let mut replied = false;
        while Instant::now() < deadline && !cancelled {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest { reply, .. }) => {
                    if !replied {
                        replied = true;
                        // Leave the tool unanswered and cancel the turn.
                        cancel.cancel();
                        drop(reply);
                    }
                }
                Ok(AgentEvent::HistoryUpdated { history, .. }) => last_history = history,
                Ok(AgentEvent::Cancelled { .. }) => cancelled = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("unexpected failure: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(cancelled, "turn should cancel");
        assert!(replied);
        let outputs: Vec<_> = last_history
            .iter()
            .filter(|item| item["type"] == "function_call_output")
            .collect();
        assert_eq!(outputs.len(), 3);
        assert!(
            outputs
                .iter()
                .all(|item| item["output"] == "Error: Cancelled by the user.")
        );
        assert!(
            last_history.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("function_call_output")
                    && (item.get("output").and_then(Value::as_str)
                        == Some("Error: Cancelled by the user.")
                        || item.get("output").and_then(Value::as_str)
                            == Some("Cancelled by the user."))
            }),
            "history: {last_history:?}"
        );
        // No follow-up request should have been made after cancelling.
        let bodies = server.finish();
        assert_eq!(bodies.len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn auth_errors_surface_before_any_request() {
        let (store, dir) = temp_store("nokey");
        store
            .update(|secrets| {
                secrets.go_api_key = None;
                Ok(())
            })
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let job = AgentJob {
            turn_id: 3,
            conversation_id: "conv3".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: None,
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: false,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Hi".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        run(job);
        let mut failed = None;
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::Failed { message, kind, .. } = event {
                failed = Some((message, kind));
            }
        }
        let (message, kind) = failed.expect("missing auth failure");
        assert_eq!(kind, ProviderErrorKind::Auth);
        assert!(message.contains("Settings → AI"), "{message}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn chatgpt_requests_place_tools_in_additional_tools_and_skip_unsupported_fields() {
        // Build a connected fake ChatGPT profile and capture the request body.
        let first = sse_completed(serde_json::json!({
            "id": "resp_1",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": "Hello!"}]}
            ]
        }));
        let server = MockServer::start(vec![first]);
        let dir = std::env::temp_dir().join(format!(
            "jpdf-agent-chatgpt-{}-{}",
            std::process::id(),
            crate::ai::util::now_unix_millis()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = CredentialStore::new(&dir);
        store
            .update(|secrets| {
                let future = crate::ai::util::now_unix_secs() + 7200;
                secrets.profiles.push(ChatGptProfile {
                    id: "p1".to_string(),
                    label: "ChatGPT".to_string(),
                    client_id: "oaiapp_test".to_string(),
                    status: ProfileStatus::Connected,
                    subject: Some("sub".to_string()),
                    name: None,
                    email: Some("user@example.com".to_string()),
                    profile_id_token: Some("id".to_string()),
                    access_token: Some("access".to_string()),
                    refresh_token: Some("refresh".to_string()),
                    expires_at: future,
                    earliest_refresh_at: None,
                    scopes: vec![
                        "chatgpt.tokens.use.direct".to_string(),
                        "offline_access".to_string(),
                    ],
                    saved_at: 1,
                    pending_refresh: None,
                });
                secrets.active_profile = Some("p1".to_string());
                Ok(())
            })
            .unwrap();
        let endpoints = ChatGptEndpoints {
            issuer: chatgpt::ISSUER.to_string(),
            authorize: format!("{}/authorize", chatgpt::ISSUER),
            token: format!("{}/token", chatgpt::ISSUER),
            revoke: None,
            jwks: format!("{}/jwks", chatgpt::ISSUER),
            models: format!("{}/models", chatgpt::ISSUER),
            responses: server.url.clone(),
        };
        let (tx, rx) = mpsc::channel();
        let job = AgentJob {
            turn_id: 4,
            conversation_id: "conv4".to_string(),
            backend: AgentBackend {
                provider: ProviderId::ChatGpt,
                model: "gpt-6.2-sol".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: Some(endpoints),
                go_url_override: None,
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: true,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Hi".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        run(job);
        let mut completed = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                AgentEvent::Completed { .. } => completed = true,
                AgentEvent::Failed { message, .. } => panic!("chatgpt run failed: {message}"),
                _ => {}
            }
        }
        assert!(completed);
        let bodies = server.finish();
        assert_eq!(bodies.len(), 1);
        let body: Value = serde_json::from_str(&bodies[0]).unwrap();
        assert!(body.get("tools").is_none());
        assert_eq!(body["input"][0]["type"], "additional_tools");
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1]["role"], "user");
        for unsupported in [
            "temperature",
            "top_p",
            "max_output_tokens",
            "previous_response_id",
            "metadata",
            "truncation",
            "background",
            "conversation",
        ] {
            assert!(
                body.get(unsupported).is_none(),
                "unexpected field {unsupported}"
            );
        }
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tool_availability_respects_image_capability() {
        let with_images: HashSet<&str> = tools::tool_specs(true).iter().map(|t| t.name).collect();
        let without_images: HashSet<&str> =
            tools::tool_specs(false).iter().map(|t| t.name).collect();
        assert!(with_images.contains("render_page"));
        assert!(without_images.contains("get_page_text"));
        assert!(!without_images.contains("render_page"));
        assert!(!without_images.contains("render_region"));
    }

    #[test]
    fn steer_workflow_mention_switches_instructions_and_tools() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_w1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_w", "call_id": "call_w", "name": "get_outline", "arguments": "{}"}
            ]
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_w2",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_w", "role": "assistant", "content": [{"type": "output_text", "text": "Switched into presentation mode."}]}
            ]
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("steer-workflow");
        let (tx, rx) = mpsc::channel();
        let (steer_tx, steer_rx) = mpsc::channel();
        let mut presentation_tools = tools::read_only_tool_specs(false);
        presentation_tools.extend(tools::presentation_tool_specs());
        let mut quiz_tools = tools::read_only_tool_specs(false);
        quiz_tools.extend(tools::quiz_author_tool_specs());
        let workflows = AgentWorkflows {
            presentation: WorkflowSetup {
                instructions: "PRESENTATION MODE INSTRUCTIONS".to_string(),
                tools: presentation_tools,
            },
            quiz: WorkflowSetup {
                instructions: "QUIZ MODE INSTRUCTIONS".to_string(),
                tools: quiz_tools,
            },
        };
        let job = AgentJob {
            turn_id: 11,
            conversation_id: "conv_workflow_steer".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "BASE INSTRUCTIONS".to_string(),
            supports_images: false,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: true,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Explain the book.".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: Some(steer_rx),
            workflows: Some(workflows),
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut consumed = None;
        let mut completed = false;
        let mut last_history = Vec::new();
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest { reply, .. }) => {
                    steer_tx
                        .send(SteerMessage {
                            id: 9,
                            input: UserInput {
                                text: "@presentation make slides".to_string(),
                                images: Vec::new(),
                                files: Vec::new(),
                            },
                            workflow: Some(WorkflowKind::Presentation),
                        })
                        .unwrap();
                    reply.send(ToolReply::text("outline")).unwrap();
                }
                Ok(AgentEvent::SteerConsumed {
                    steer_id, workflow, ..
                }) => consumed = Some((steer_id, workflow)),
                Ok(AgentEvent::HistoryUpdated { history, .. }) => last_history = history,
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed, "steered workflow turn should finish");
        assert_eq!(consumed, Some((9, Some(WorkflowKind::Presentation))));
        assert!(
            last_history
                .iter()
                .any(|item| item.get("type").and_then(Value::as_str)
                    == Some(crate::ai::workflow::STEER_USER_ITEM_TYPE)),
            "history: {last_history:?}"
        );
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let first_body: Value = serde_json::from_str(&bodies[0]).unwrap();
        let first_tools = first_body["tools"].to_string();
        assert!(!first_tools.contains("presentation_start"), "{first_tools}");
        let second_body: Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(
            second_body["instructions"],
            "PRESENTATION MODE INSTRUCTIONS"
        );
        let second_tools = second_body["tools"].to_string();
        assert!(
            second_tools.contains("presentation_start"),
            "{second_tools}"
        );
        assert!(
            second_body["input"]
                .to_string()
                .contains("@presentation make slides")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn visual_tool_appends_local_image_marker_and_strips_it_from_provider_input() {
        let first = sse_completed(serde_json::json!({
            "id": "resp_v1",
            "status": "completed",
            "output": [
                {"type": "function_call", "id": "fc_v", "call_id": "call_img", "name": "show_pdf_image", "arguments": "{\"page\":5,\"caption\":\"A figure\"}"}
            ]
        }));
        let second = sse_completed(serde_json::json!({
            "id": "resp_v2",
            "status": "completed",
            "output": [
                {"type": "message", "id": "msg_v", "role": "assistant", "content": [{"type": "output_text", "text": "Here is the figure."}]}
            ]
        }));
        let server = MockServer::start(vec![first, second]);
        let (store, dir) = temp_store("visual-marker");
        let (tx, rx) = mpsc::channel();
        let job = AgentJob {
            turn_id: 12,
            conversation_id: "conv_visual".to_string(),
            backend: AgentBackend {
                provider: ProviderId::OpenCodeGo,
                model: "test-model".to_string(),
                reasoning_effort: String::new(),
                context_window: None,
                store,
                chatgpt_endpoints: None,
                go_url_override: Some(server.url.clone()),
            },
            session_id: "ses_test".to_string(),
            instructions: "Be helpful.".to_string(),
            supports_images: true,
            suggest_title: false,
            extra_tools: Vec::new(),
            read_only_pdf_tools: false,
            history: Vec::new(),
            user_input: Some(UserInput {
                text: "Show the figure on page 5.".to_string(),
                images: Vec::new(),
                files: Vec::new(),
            }),
            steer_rx: None,
            workflows: None,
            cancel: CancelToken::new(),
            events: tx,
            wake: Arc::new(|| {}),
        };
        let worker = std::thread::spawn(move || run(job));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut completed = false;
        let mut last_history = Vec::new();
        while Instant::now() < deadline && !completed {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(AgentEvent::ToolRequest { reply, .. }) => {
                    reply
                        .send(ToolReply {
                            result: responses::ToolResultContent {
                                text: "Rendered page 5.".to_string(),
                                images: vec![responses::ImageAttachment::new(
                                    "page-5.png",
                                    "image/png",
                                    "iVBORw0KGgo=",
                                )],
                                is_error: false,
                            },
                        })
                        .unwrap();
                }
                Ok(AgentEvent::HistoryUpdated { history, .. }) => last_history = history,
                Ok(AgentEvent::Completed { .. }) => completed = true,
                Ok(AgentEvent::Failed { message, .. }) => panic!("agent failed: {message}"),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        worker.join().unwrap();
        assert!(completed);
        let marker = last_history
            .iter()
            .find(|item| {
                item.get("type").and_then(Value::as_str)
                    == Some(crate::ai::workflow::AI_IMAGE_ITEM_TYPE)
            })
            .expect("visual marker in history");
        assert_eq!(marker["call_id"], "call_img");
        assert_eq!(marker["caption"], "A figure");
        assert_eq!(marker["source"], "Page 5");
        assert!(last_history.iter().any(|item| {
            item.get("type").and_then(Value::as_str) == Some("function_call_output")
                && item["output"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["type"] == "input_image"))
        }));
        let bodies = server.finish();
        assert_eq!(bodies.len(), 2);
        let second_body: Value = serde_json::from_str(&bodies[1]).unwrap();
        let input = second_body["input"].to_string();
        assert!(!input.contains("jpdf_ai_image"), "{input}");
        assert!(input.contains("function_call_output"), "{input}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

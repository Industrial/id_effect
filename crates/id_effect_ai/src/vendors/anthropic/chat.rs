//! Anthropic Messages API (`POST /v1/messages`), buffered and streamed (SSE).
//!
//! System messages map to the top-level `system` field (several are joined by a blank line).
//! Every request carries `max_tokens` (the request's
//! [`max_tokens`](crate::ChatRequest::max_tokens), else
//! [`AiLimits::max_tokens`](crate::AiLimits::max_tokens)). The API key is held as a
//! [`Secret`] and only exposed to build the `x-api-key` header.
//!
//! Tool calling: [`ChatRequest::tools`] are sent as `tools` with an `input_schema`; an assistant
//! turn with tool calls becomes `tool_use` content blocks, and consecutive [`ChatRole::Tool`]
//! messages become one user turn of `tool_result` blocks (the Messages API wants every result of
//! a turn in the next user message). A reply's `tool_use` blocks become [`ToolCall`]s.
//! [`ChatRequest::tool_choice`] is sent as `tool_choice` (`auto`, `none`, `any`, `tool`) and
//! [`ChatRequest::temperature`] as `temperature` (the API takes 0 to 1; a larger value is refused
//! before sending). This adapter sends no JSON output mode: [`ChatRequest::response_format`] is
//! ignored, and structured output relies on the schema instruction and repair loop of
//! `structured`.
//!
//! Streaming: text deltas, `tool_use` blocks (as [`ToolCallDelta`]s: the block's id and name,
//! then its `input_json_delta` fragments), the usage of `message_start` and `message_delta`, and
//! the stop reason become [`CompletionChunk`] fields.
//!
//! Prompt caching: a [`CacheControl`] on a message ([`ChatMessage::cache`]) or on the tools
//! ([`ChatRequest::cache_tools`]) is sent as `cache_control` on that message's last content
//! block (system messages then go out as text blocks) or on the last tool definition. Prompt
//! caching is generally available under `anthropic-version: 2023-06-01`, so no beta header is
//! sent. A request with more than [`MAX_CACHE_BREAKPOINTS`] breakpoints is refused before
//! sending.

use std::fmt;
use std::sync::Arc;

use id_effect::{Effect, HCons, HNil, Layer, Stream};
use id_effect_config::Secret;
use id_effect_platform_core::http::{HttpClient, HttpRequest, HttpResponse};
use serde::Deserialize;
use serde_json::json;

use crate::chat::{
  CacheControl, ChatMessage, ChatRequest, ChatResponse, ChatRole, LanguageModel,
  LanguageModelService, ToolCall, ToolChoice, ToolDefinition, Usage, provide_language_model,
};
use crate::config::AiConfig;
use crate::error::{AiError, truncate_detail};
use crate::http_util::join_url;
use crate::stream::{CompletionChunk, SseMessage, SseStep, ToolCallDelta};
use crate::tracing_util::{observe_chat, observe_chat_stream};
use crate::vendors::Transport;

/// The `anthropic-version` header sent with every request.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Most prompt-cache breakpoints (`cache_control` blocks) the Messages API takes in one request.
pub const MAX_CACHE_BREAKPOINTS: usize = 4;

/// Anthropic Messages API client. `Debug` never prints the API key.
#[derive(Clone)]
pub struct AnthropicLanguageModel {
  transport: Transport,
  api_key: Secret<String>,
  base_url: String,
}

impl fmt::Debug for AnthropicLanguageModel {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("AnthropicLanguageModel")
      .field("base_url", &self.base_url)
      .field("api_key", &self.api_key)
      .field("transport", &self.transport)
      .finish()
  }
}

impl AnthropicLanguageModel {
  /// Create from the platform HTTP client and config (requires the API key).
  pub fn new(client: Arc<dyn HttpClient>, config: &AiConfig) -> Result<Self, AiError> {
    let api_key = config.require_anthropic_key()?.clone();
    Ok(Self {
      transport: Transport::new(client, config),
      api_key,
      base_url: config.anthropic_base_url.clone(),
    })
  }

  /// Create with the client [`AiConfig::http_client`] builds (SSRF policy and timeouts of
  /// [`AiConfig::http`]).
  #[cfg(feature = "native")]
  pub fn from_config(config: &AiConfig) -> Result<Self, AiError> {
    Self::new(config.http_client(), config)
  }

  /// The `system` field and the `messages` of the wire request. System messages are joined into
  /// one string, or, when one of them carries a cache breakpoint, sent as one text block each
  /// (the breakpoint on its block). A message with a breakpoint is sent as content blocks with
  /// `cache_control` on its last block.
  fn split_system(messages: &[ChatMessage]) -> (Option<serde_json::Value>, Vec<serde_json::Value>) {
    let system: Vec<&ChatMessage> = messages
      .iter()
      .filter(|m| m.role == ChatRole::System)
      .collect();
    let system = if system.is_empty() {
      None
    } else if system.iter().any(|m| m.cache.is_some()) {
      Some(json!(
        system
          .iter()
          .map(|m| cached(json!({ "type": "text", "text": m.content }), m.cache))
          .collect::<Vec<_>>()
      ))
    } else {
      let texts: Vec<&str> = system.iter().map(|m| m.content.as_str()).collect();
      Some(json!(texts.join("\n\n")))
    };
    (system, Self::wire_messages(messages))
  }

  /// The non-system messages as Messages API turns.
  fn wire_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = Vec::new();
    // `tool_result` blocks waiting to be sent as one user turn.
    let mut results: Vec<serde_json::Value> = Vec::new();
    let flush = |out: &mut Vec<serde_json::Value>, results: &mut Vec<serde_json::Value>| {
      if !results.is_empty() {
        out.push(json!({ "role": "user", "content": std::mem::take(results) }));
      }
    };
    for m in messages {
      match m.role {
        ChatRole::System => {}
        ChatRole::Tool => results.push(cached(
          json!({
            "type": "tool_result",
            "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
          }),
          m.cache,
        )),
        ChatRole::User => {
          flush(&mut out, &mut results);
          out.push(text_turn("user", m));
        }
        ChatRole::Assistant => {
          flush(&mut out, &mut results);
          out.push(if m.tool_calls.is_empty() {
            text_turn("assistant", m)
          } else {
            tool_call_turn(m)
          });
        }
      }
    }
    flush(&mut out, &mut results);
    out
  }

  /// The tool definitions, with `cache` (when set) on the last one.
  fn build_tools(tools: &[ToolDefinition], cache: Option<CacheControl>) -> Vec<serde_json::Value> {
    let last = tools.len().saturating_sub(1);
    tools
      .iter()
      .enumerate()
      .map(|(i, t)| {
        let def =
          json!({ "name": t.name, "description": t.description, "input_schema": t.parameters });
        if i == last { cached(def, cache) } else { def }
      })
      .collect()
  }

  fn tool_choice(choice: &ToolChoice) -> serde_json::Value {
    match choice {
      ToolChoice::None => json!({ "type": "none" }),
      ToolChoice::Required => json!({ "type": "any" }),
      ToolChoice::Tool(name) => json!({ "type": "tool", "name": name }),
      // `Auto` and any later variant: the vendor's default.
      _ => json!({ "type": "auto" }),
    }
  }

  /// Checks what the Messages API refuses and the neutral validation lets through: a
  /// temperature above 1, and more than [`MAX_CACHE_BREAKPOINTS`] cache breakpoints.
  fn check_request(req: &ChatRequest) -> Result<(), AiError> {
    if let Some(t) = req.temperature
      && !t.within(1.0)
    {
      return Err(AiError::InvalidRequest(
        "the Anthropic API takes a temperature from 0 to 1".into(),
      ));
    }
    let breakpoints = req.messages.iter().filter(|m| m.cache.is_some()).count()
      + usize::from(req.cache_tools.is_some() && !req.tools.is_empty());
    if breakpoints > MAX_CACHE_BREAKPOINTS {
      return Err(AiError::InvalidRequest(format!(
        "the Anthropic API takes at most {MAX_CACHE_BREAKPOINTS} cache breakpoints, the request \
         has {breakpoints}"
      )));
    }
    Ok(())
  }

  /// The validated Messages API request for `req` (`stream` selects SSE).
  fn messages_request(&self, req: &ChatRequest, stream: bool) -> Result<HttpRequest, AiError> {
    req.validate()?;
    Self::check_request(req)?;
    let (system, messages) = Self::split_system(&req.messages);
    let mut body = json!({
      "model": req.model,
      "max_tokens": req.effective_max_tokens(self.transport.limits.max_tokens),
      "messages": messages,
    });
    if stream {
      body["stream"] = json!(true);
    }
    if let Some(s) = system {
      body["system"] = s;
    }
    if !req.tools.is_empty() {
      body["tools"] = json!(Self::build_tools(&req.tools, req.cache_tools));
      if let Some(choice) = &req.tool_choice {
        body["tool_choice"] = Self::tool_choice(choice);
      }
    }
    if let Some(t) = req.temperature {
      body["temperature"] = json!(t.value());
    }
    self.transport.post_json(
      join_url(&self.base_url, "v1/messages"),
      vec![
        ("x-api-key".to_string(), self.api_key.expose().clone()),
        (
          "anthropic-version".to_string(),
          ANTHROPIC_VERSION.to_string(),
        ),
      ],
      &body,
      stream,
    )
  }

  fn parse_completion(resp: HttpResponse) -> Result<ChatResponse, AiError> {
    let parsed: AnthropicResponse =
      serde_json::from_slice(&resp.body).map_err(|e| AiError::InvalidJson(e.to_string()))?;
    let content: String = parsed
      .content
      .iter()
      .filter(|b| b.kind == "text")
      .filter_map(|b| b.text.as_deref())
      .collect();
    let tool_calls: Vec<ToolCall> = parsed
      .content
      .into_iter()
      .filter(|b| b.kind == "tool_use")
      .map(|b| {
        ToolCall::new(
          b.id.unwrap_or_default(),
          b.name.unwrap_or_default(),
          b.input.unwrap_or_else(|| json!({})),
        )
      })
      .collect();
    if content.is_empty() && tool_calls.is_empty() {
      return Err(AiError::EmptyResponse);
    }
    let usage = parsed.usage.map_or_else(Usage::default, |u| {
      Usage::new(u.input_tokens.unwrap_or(0), u.output_tokens.unwrap_or(0))
    });
    let resp = ChatResponse::text(content)
      .with_usage(usage)
      .with_tool_calls(tool_calls);
    Ok(match parsed.stop_reason {
      Some(reason) => resp.with_stop_reason(reason),
      None => resp,
    })
  }
}

#[derive(Deserialize)]
struct AnthropicResponse {
  content: Vec<AnthropicBlock>,
  usage: Option<AnthropicUsage>,
  stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicBlock {
  #[serde(rename = "type")]
  kind: String,
  text: Option<String>,
  /// `tool_use` blocks: the call id, tool name and input object.
  id: Option<String>,
  name: Option<String>,
  input: Option<serde_json::Value>,
}

/// A plain turn of `role`: its text as a string, or as one text block carrying the message's
/// cache breakpoint.
fn text_turn(role: &str, m: &ChatMessage) -> serde_json::Value {
  let content = match m.cache {
    None => json!(m.content),
    Some(_) => json!([cached(
      json!({ "type": "text", "text": m.content }),
      m.cache
    )]),
  };
  json!({ "role": role, "content": content })
}

/// An assistant turn that asked for tools: its text (when any) and `tool_use` blocks, the
/// message's cache breakpoint on the last block.
fn tool_call_turn(m: &ChatMessage) -> serde_json::Value {
  let mut blocks = Vec::new();
  if !m.content.is_empty() {
    blocks.push(json!({ "type": "text", "text": m.content }));
  }
  blocks.extend(m.tool_calls.iter().map(|c| {
    json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": tool_input(&c.arguments) })
  }));
  if let Some(last) = blocks.pop() {
    blocks.push(cached(last, m.cache));
  }
  json!({ "role": "assistant", "content": blocks })
}

/// `block` with `cache_control` for `cache` (unchanged without one).
fn cached(mut block: serde_json::Value, cache: Option<CacheControl>) -> serde_json::Value {
  if let Some(cache) = cache {
    block["cache_control"] = cache_control(cache);
  }
  block
}

/// The wire `cache_control` of a breakpoint.
fn cache_control(cache: CacheControl) -> serde_json::Value {
  match cache {
    CacheControl::EphemeralOneHour => json!({ "type": "ephemeral", "ttl": "1h" }),
    // `Ephemeral` and any later variant: the default lifetime.
    _ => json!({ "type": "ephemeral" }),
  }
}

/// A call's `input` for the wire: the Messages API takes an object, so anything else (a JSON
/// string kept from another vendor's malformed arguments) is wrapped as `{"value": ...}`.
fn tool_input(arguments: &serde_json::Value) -> serde_json::Value {
  if arguments.is_object() {
    arguments.clone()
  } else {
    json!({ "value": arguments })
  }
}

#[derive(Deserialize)]
struct AnthropicUsage {
  input_tokens: Option<u32>,
  output_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct AnthropicStreamEvent {
  #[serde(rename = "type")]
  kind: String,
  /// The content block a `content_block_*` event is about.
  index: Option<u32>,
  delta: Option<AnthropicStreamDelta>,
  error: Option<AnthropicStreamError>,
  /// `content_block_start`: the block (a `tool_use` block carries the call id and name).
  content_block: Option<AnthropicBlock>,
  /// `message_start`: the message, with the prompt's usage.
  message: Option<AnthropicStreamMessage>,
  /// `message_delta`: the usage so far.
  usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct AnthropicStreamMessage {
  usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct AnthropicStreamDelta {
  text: Option<String>,
  /// `input_json_delta`: a fragment of a tool call's input JSON.
  partial_json: Option<String>,
  /// `message_delta`: why generation stopped.
  stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicStreamError {
  message: Option<String>,
}

impl AnthropicUsage {
  fn usage(&self) -> Usage {
    Usage::new(
      self.input_tokens.unwrap_or(0),
      self.output_tokens.unwrap_or(0),
    )
  }
}

/// A chunk of `tool_calls`, or a skip when there is none.
fn tool_call_step(delta: Option<ToolCallDelta>) -> SseStep {
  match delta {
    Some(d) => SseStep::Chunk(CompletionChunk::default().with_tool_calls(vec![d])),
    None => SseStep::Skip,
  }
}

/// A `content_block_delta`: text is a delta, an `input_json_delta` fragment a tool-call delta of
/// block `index`.
fn block_delta(index: u32, delta: Option<AnthropicStreamDelta>) -> SseStep {
  let Some(delta) = delta else {
    return SseStep::Skip;
  };
  match (delta.text, delta.partial_json) {
    (Some(text), _) if !text.is_empty() => SseStep::Delta(text),
    (_, Some(json)) if !json.is_empty() => {
      tool_call_step(Some(ToolCallDelta::arguments(index, json)))
    }
    _ => SseStep::Skip,
  }
}

/// A `message_delta`: the stop reason and the usage so far.
fn message_delta(ev: AnthropicStreamEvent) -> SseStep {
  let chunk = CompletionChunk {
    stop_reason: ev.delta.and_then(|d| d.stop_reason),
    usage: ev.usage.as_ref().map(AnthropicUsage::usage),
    ..CompletionChunk::default()
  };
  if chunk.is_empty() {
    SseStep::Skip
  } else {
    SseStep::Chunk(chunk)
  }
}

/// One Anthropic stream event: `content_block_delta` text is a delta and its `input_json_delta`
/// a tool-call delta, a `tool_use` `content_block_start` opens a tool call, `message_start` and
/// `message_delta` carry usage and the stop reason, `message_stop` ends the stream, `error`
/// fails it, every other type (`ping`, ...) is skipped.
fn decode_stream_event(msg: &SseMessage) -> SseStep {
  let data = msg.data();
  if data.trim().is_empty() {
    return SseStep::Skip;
  }
  let ev = match serde_json::from_str::<AnthropicStreamEvent>(&data) {
    Ok(ev) => ev,
    Err(e) => return SseStep::Fail(AiError::InvalidJson(e.to_string())),
  };
  let index = ev.index.unwrap_or(0);
  match ev.kind.as_str() {
    "content_block_delta" => block_delta(index, ev.delta),
    "content_block_start" => tool_call_step(
      ev.content_block
        .filter(|b| b.kind == "tool_use")
        .map(|b| ToolCallDelta::start(index, b.id.unwrap_or_default(), b.name.unwrap_or_default())),
    ),
    "message_start" => match ev.message.and_then(|m| m.usage) {
      Some(u) => SseStep::Chunk(CompletionChunk::default().with_usage(u.usage())),
      None => SseStep::Skip,
    },
    "message_delta" => message_delta(ev),
    "message_stop" => SseStep::Done,
    "error" => SseStep::Fail(AiError::Upstream(truncate_detail(format!(
      "stream error: {}",
      ev.error.and_then(|e| e.message).unwrap_or_default()
    )))),
    _ => SseStep::Skip,
  }
}

impl LanguageModel for AnthropicLanguageModel {
  fn complete(&self, req: ChatRequest) -> Effect<ChatResponse, AiError> {
    let this = self.clone();
    let body = req.clone();
    let call = self.transport.call(
      Arc::new(move || this.messages_request(&body, false)),
      Self::parse_completion,
    );
    observe_chat("anthropic", &req, self.transport.log_prompts, call)
  }

  fn complete_stream(&self, req: ChatRequest) -> Effect<Stream<CompletionChunk, AiError>, AiError> {
    let this = self.clone();
    let body = req.clone();
    let open = self.transport.open_stream(
      Arc::new(move || this.messages_request(&body, true)),
      decode_stream_event,
    );
    observe_chat_stream("anthropic", &req, self.transport.log_prompts, open)
  }
}

/// Register Anthropic [`LanguageModel`]: a [`Layer`] providing [`LanguageModelService`].
pub fn provide_anthropic_language_model<E: Send + 'static>(
  client: Arc<dyn HttpClient>,
  config: AiConfig,
) -> Result<Layer<HCons<LanguageModelService, HNil>, E>, AiError> {
  Ok(provide_language_model(AnthropicLanguageModel::new(
    client, &config,
  )?))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn event(data: &str) -> SseStep {
    decode_stream_event(&SseMessage {
      event: None,
      data_lines: vec![data.to_string()],
    })
  }

  #[test]
  fn stream_events_decode() {
    assert_eq!(event(" "), SseStep::Skip);
    assert_eq!(
      event(r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"yo"}}"#),
      SseStep::Delta("yo".into())
    );
    assert_eq!(
      event(r#"{"type":"content_block_delta","delta":{"type":"input_json_delta"}}"#),
      SseStep::Skip
    );
    assert_eq!(event(r#"{"type":"ping"}"#), SseStep::Skip);
    assert_eq!(event(r#"{"type":"message_stop"}"#), SseStep::Done);
    assert!(matches!(
      event(r#"{"type":"error","error":{"message":"Overloaded"}}"#),
      SseStep::Fail(AiError::Upstream(m)) if m.contains("Overloaded")
    ));
    assert!(matches!(event("{"), SseStep::Fail(AiError::InvalidJson(_))));
  }

  fn response(body: &str) -> HttpResponse {
    HttpResponse {
      status: 200,
      headers: vec![],
      body: body.as_bytes().to_vec(),
    }
  }

  #[test]
  fn completion_parsing() {
    let resp = AnthropicLanguageModel::parse_completion(response(
      r#"{"content":[{"type":"text","text":"a"},{"type":"tool_use"},{"type":"text","text":"b"}],"usage":{"input_tokens":4,"output_tokens":5},"stop_reason":"end_turn"}"#,
    ))
    .expect("parse");
    assert_eq!(resp.content, "ab");
    assert_eq!(resp.usage, Usage::new(4, 5));
    assert_eq!(resp.stop_reason.as_deref(), Some("end_turn"));
    let resp = AnthropicLanguageModel::parse_completion(response(
      r#"{"content":[{"type":"text","text":"x"}]}"#,
    ))
    .expect("parse");
    assert_eq!(resp.usage, Usage::default());
    assert_eq!(
      AnthropicLanguageModel::parse_completion(response(r#"{"content":[]}"#)),
      Err(AiError::EmptyResponse)
    );
    assert!(matches!(
      AnthropicLanguageModel::parse_completion(response("[")),
      Err(AiError::InvalidJson(_))
    ));
  }

  #[test]
  fn system_messages_are_joined() {
    let (system, messages) = AnthropicLanguageModel::split_system(&[
      ChatMessage::system("a"),
      ChatMessage::user("u"),
      ChatMessage::system("b"),
      ChatMessage::assistant("x"),
    ]);
    assert_eq!(system, Some(json!("a\n\nb")));
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["role"], "assistant");
    let (system, _) = AnthropicLanguageModel::split_system(&[ChatMessage::user("u")]);
    assert_eq!(system, None);
  }

  #[test]
  fn tool_turns_become_content_blocks() {
    let (_, messages) = AnthropicLanguageModel::split_system(&[
      ChatMessage::user("q"),
      ChatMessage::assistant_tool_calls(
        "let me look",
        vec![
          ToolCall::new("t1", "lookup", json!({"id": 1})),
          ToolCall::new("t2", "raw", json!("{oops")),
        ],
      ),
      ChatMessage::tool_result("t1", "{\"name\":\"Ada\"}"),
      ChatMessage::system("between results"),
      ChatMessage::tool_result("t2", "{\"error\":\"x\"}"),
      ChatMessage::assistant_tool_calls("", vec![ToolCall::new("t3", "lookup", json!({}))]),
      ChatMessage::tool_result("t3", "{}"),
    ]);
    assert_eq!(messages.len(), 5);
    assert_eq!(
      messages[1]["content"][0],
      json!({"type": "text", "text": "let me look"})
    );
    assert_eq!(
      messages[1]["content"][1],
      json!({"type": "tool_use", "id": "t1", "name": "lookup", "input": {"id": 1}})
    );
    assert_eq!(
      messages[1]["content"][2]["input"],
      json!({"value": "{oops"})
    );
    // Both results of the turn are one user message.
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"].as_array().map(Vec::len), Some(2));
    assert_eq!(messages[2]["content"][1]["tool_use_id"], "t2");
    assert_eq!(messages[3]["content"].as_array().map(Vec::len), Some(1));
    assert_eq!(messages[4]["content"][0]["type"], "tool_result");
    assert_eq!(
      AnthropicLanguageModel::build_tools(
        &[ToolDefinition::new("a", "b", json!({"type": "object"}))],
        None
      ),
      vec![json!({"name": "a", "description": "b", "input_schema": {"type": "object"}})]
    );
  }

  #[test]
  fn stream_tool_calls_usage_and_stop_reason_decode() {
    let chunk = |step: SseStep| match step {
      SseStep::Chunk(c) => c,
      other => panic!("expected a chunk, got {other:?}"),
    };
    let c = chunk(event(
      r#"{"type":"message_start","message":{"usage":{"input_tokens":25,"output_tokens":1}}}"#,
    ));
    assert_eq!(c.usage, Some(Usage::new(25, 1)));
    let c = chunk(event(
      r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"weather","input":{}}}"#,
    ));
    assert_eq!(
      c.tool_calls,
      vec![ToolCallDelta::start(1, "toolu_1", "weather")]
    );
    assert_eq!(
      event(
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#
      ),
      SseStep::Skip
    );
    let c = chunk(event(
      r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}"#,
    ));
    assert_eq!(c.tool_calls, vec![ToolCallDelta::arguments(1, "{\"a\":")]);
    let c = chunk(event(
      r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":15}}"#,
    ));
    assert_eq!(c.stop_reason.as_deref(), Some("tool_use"));
    assert_eq!(c.usage, Some(Usage::new(0, 15)));
    assert!(!c.done);
    assert_eq!(
      event(r#"{"type":"message_delta","delta":{}}"#),
      SseStep::Skip
    );
    assert_eq!(
      event(r#"{"type":"message_start","message":{}}"#),
      SseStep::Skip
    );
  }

  fn model() -> AnthropicLanguageModel {
    let config = AiConfig::default().with_anthropic_api_key("k");
    AnthropicLanguageModel::from_config(&config).expect("model")
  }

  fn body(req: &ChatRequest) -> Result<serde_json::Value, AiError> {
    model()
      .messages_request(req, false)
      .map(|r| serde_json::from_slice(&r.body.expect("body")).expect("json"))
  }

  #[test]
  fn temperature_and_tool_choice_serialize() {
    let tools = vec![ToolDefinition::new(
      "lookup",
      "find",
      json!({"type": "object"}),
    )];
    let plain = body(&ChatRequest::user("m", "q")).expect("plain");
    assert!(plain.get("temperature").is_none() && plain.get("tool_choice").is_none());
    let req = ChatRequest::user("m", "q")
      .with_tools(tools.clone())
      .with_temperature(0.5)
      .with_response_format(crate::ResponseFormat::JsonObject);
    let wire = body(&req).expect("body");
    assert_eq!(wire["temperature"], json!(0.5));
    // No JSON mode on this API: the format is not sent.
    assert!(wire.get("response_format").is_none());
    for (choice, expected) in [
      (ToolChoice::Auto, json!({"type": "auto"})),
      (ToolChoice::None, json!({"type": "none"})),
      (ToolChoice::Required, json!({"type": "any"})),
      (
        ToolChoice::Tool("lookup".into()),
        json!({"type": "tool", "name": "lookup"}),
      ),
    ] {
      let wire = body(&req.clone().with_tool_choice(choice)).expect("body");
      assert_eq!(wire["tool_choice"], expected);
    }
    // Without tools the choice is not sent (`None` is the only one valid there).
    let wire = body(&ChatRequest::user("m", "q").with_tool_choice(ToolChoice::None)).expect("b");
    assert!(wire.get("tool_choice").is_none());
    // This API takes 0..=1.
    assert!(matches!(
      body(&ChatRequest::user("m", "q").with_temperature(1.5)),
      Err(AiError::InvalidRequest(m)) if m.contains("0 to 1")
    ));
  }

  #[test]
  fn cache_control_serializes_on_system_tools_and_messages() {
    let tools = vec![
      ToolDefinition::new("a", "first", json!({"type": "object"})),
      ToolDefinition::new("b", "second", json!({"type": "object"})),
    ];
    let req = ChatRequest::new(
      "m",
      vec![
        ChatMessage::system("rules").with_cache(CacheControl::EphemeralOneHour),
        ChatMessage::system("context"),
        ChatMessage::user("q").with_cache(CacheControl::Ephemeral),
        ChatMessage::assistant_tool_calls("", vec![ToolCall::new("t1", "a", json!({}))]),
        ChatMessage::tool_result("t1", "{}").with_cache(CacheControl::Ephemeral),
      ],
    )
    .with_tools(tools)
    .with_cached_tools(CacheControl::Ephemeral);
    let wire = body(&req).expect("body");
    let ephemeral = json!({"type": "ephemeral"});
    assert_eq!(
      wire["system"],
      json!([
        {"type": "text", "text": "rules", "cache_control": {"type": "ephemeral", "ttl": "1h"}},
        {"type": "text", "text": "context"},
      ])
    );
    assert!(wire["tools"][0].get("cache_control").is_none());
    assert_eq!(wire["tools"][1]["cache_control"], ephemeral);
    assert_eq!(
      wire["messages"][0],
      json!({"role": "user", "content": [
        {"type": "text", "text": "q", "cache_control": {"type": "ephemeral"}}
      ]})
    );
    assert!(
      wire["messages"][1]["content"][0]
        .get("cache_control")
        .is_none()
    );
    assert_eq!(wire["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(
      wire["messages"][2]["content"][0]["cache_control"],
      ephemeral
    );

    // An assistant tool-call turn carries its breakpoint on its last block.
    let (_, messages) = AnthropicLanguageModel::split_system(&[ChatMessage::assistant_tool_calls(
      "hm",
      vec![ToolCall::new("t1", "a", json!({}))],
    )
    .with_cache(CacheControl::Ephemeral)]);
    assert!(messages[0]["content"][0].get("cache_control").is_none());
    assert_eq!(messages[0]["content"][1]["cache_control"], ephemeral);

    // Without breakpoints the wire is as before: a system string, string contents.
    let wire = body(&ChatRequest::new(
      "m",
      vec![ChatMessage::system("s"), ChatMessage::user("u")],
    ))
    .expect("body");
    assert_eq!(wire["system"], json!("s"));
    assert_eq!(wire["messages"][0]["content"], json!("u"));

    // More than four breakpoints are refused before sending.
    let many: Vec<ChatMessage> = (0..5)
      .map(|i| ChatMessage::user(format!("m{i}")).with_cache(CacheControl::Ephemeral))
      .collect();
    assert!(matches!(
      body(&ChatRequest::new("m", many)),
      Err(AiError::InvalidRequest(m)) if m.contains("at most 4")
    ));
  }

  #[test]
  fn tool_use_blocks_parse_from_the_reply() {
    let resp = AnthropicLanguageModel::parse_completion(response(
      r#"{"content":[{"type":"tool_use","id":"t1","name":"lookup","input":{"id":1}},{"type":"tool_use"}],"stop_reason":"tool_use"}"#,
    ))
    .expect("parse");
    assert_eq!(resp.content, "");
    assert_eq!(
      resp.tool_calls,
      vec![
        ToolCall::new("t1", "lookup", json!({"id": 1})),
        ToolCall::new("", "", json!({})),
      ]
    );
  }
}

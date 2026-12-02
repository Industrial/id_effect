//! The streaming agent loop (`ToolLoop::stream`): scripted, so every event sequence and every
//! bound is deterministic, and against both vendors' SSE wire formats on wiremock (no live
//! vendor call, D8).
#![cfg(all(feature = "tools", feature = "test-util"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use id_effect::{Effect, HCons, HNil, Schema, sleep, succeed};
use id_effect_ai::agent::{AgentEvent, ToolLoop, ToolLoopBudget, ToolLoopOutcome};
use id_effect_ai::testing::ScriptedModel;
use id_effect_ai::tools::{Tool, ToolError, ToolSet};
use id_effect_ai::{
  AiError, ChatRequest, ChatResponse, ChatRole, CompletionChunk, LanguageModelService, ToolCall,
  ToolCallDelta, Usage,
};
use serde_json::json;

#[derive(Clone, Debug, PartialEq, Schema)]
struct City {
  name: String,
}

#[derive(Clone, Debug, PartialEq, Schema)]
struct Weather {
  celsius: i64,
}

fn weather(runs: Arc<AtomicUsize>) -> ToolSet {
  ToolSet::new()
    .with(Tool::new(
      "weather",
      "Current weather in a city",
      move |c: City| -> Effect<Weather, String> {
        runs.fetch_add(1, Ordering::SeqCst);
        succeed(Weather {
          celsius: i64::try_from(c.name.len()).unwrap_or(0),
        })
      },
    ))
    .expect("weather")
}

/// Every event of a streamed run, or its typed failure with the events before it.
fn run_events(lp: &ToolLoop, model: &ScriptedModel) -> (Vec<AgentEvent>, Option<AiError>) {
  let mut stream = lp.stream_with(model.service(), ChatRequest::user("m", "Weather in Ghent?"));
  let mut out = Vec::new();
  loop {
    match stream.next_chunk().block_on().into_result() {
      Ok(Some((chunk, rest))) => {
        out.extend(chunk.into_vec());
        stream = rest;
      }
      Ok(None) => return (out, None),
      Err(cause) => return (out, Some(cause.fail_option().expect("typed failure"))),
    }
  }
}

fn tokens(events: &[AgentEvent]) -> String {
  events
    .iter()
    .filter_map(|e| match e {
      AgentEvent::Token(t) => Some(t.as_str()),
      _ => None,
    })
    .collect()
}

fn done(events: &[AgentEvent]) -> &ToolLoopOutcome {
  match events.last() {
    Some(AgentEvent::Done(outcome)) => outcome,
    other => panic!("the last event is not Done: {other:?}"),
  }
}

#[test]
fn stream_yields_tokens_then_done() {
  let model = ScriptedModel::new().stream(["It is ", "21 °C", " in Ghent."]);
  let (events, err) = run_events(&ToolLoop::new(ToolSet::new()), &model);
  assert_eq!(err, None);
  assert_eq!(
    events[..3],
    [
      AgentEvent::Token("It is ".into()),
      AgentEvent::Token("21 °C".into()),
      AgentEvent::Token(" in Ghent.".into()),
    ]
  );
  assert_eq!(events.len(), 4);
  let outcome = done(&events);
  assert_eq!(outcome.response.content, "It is 21 °C in Ghent.");
  assert_eq!((outcome.steps, outcome.tool_calls), (1, 0));
  // The model was offered the loop's (empty) tool set and called once.
  assert_eq!(model.requests().len(), 1);
}

#[test]
fn stream_tool_call_tool_result_final_answer_round_trip() {
  let runs = Arc::new(AtomicUsize::new(0));
  // The first reply streams its tool call in fragments, as a vendor does.
  let model = ScriptedModel::new()
    .chunks(vec![
      CompletionChunk::text("Let me check. ").with_usage(Usage::new(10, 0)),
      CompletionChunk::default().with_tool_calls(vec![ToolCallDelta::start(0, "c1", "weather")]),
      CompletionChunk::default().with_tool_calls(vec![ToolCallDelta::arguments(0, "{\"name\":")]),
      CompletionChunk::default().with_tool_calls(vec![
        ToolCallDelta::arguments(0, "\"Ghent\"}"),
        ToolCallDelta::start(1, "c2", "rm_rf"),
      ]),
      CompletionChunk::end()
        .with_usage(Usage::new(0, 4))
        .with_stop_reason("tool_calls"),
    ])
    .respond(ChatResponse::text("It is 5 °C in Ghent.").with_usage(Usage::new(20, 3)));
  let (events, err) = run_events(&ToolLoop::new(weather(Arc::clone(&runs))), &model);
  assert_eq!(err, None);

  assert_eq!(events[0], AgentEvent::Token("Let me check. ".into()));
  assert_eq!(
    events[1],
    AgentEvent::ToolCall(ToolCall::new("c1", "weather", json!({"name": "Ghent"})))
  );
  assert_eq!(
    events[2],
    AgentEvent::ToolCall(ToolCall::new("c2", "rm_rf", json!({})))
  );
  match &events[3] {
    AgentEvent::ToolResult {
      id,
      name,
      content,
      refusal,
      ..
    } => {
      assert_eq!((id.as_str(), name.as_str()), ("c1", "weather"));
      assert_eq!(content, r#"{"celsius":5}"#);
      assert_eq!(refusal, &None);
    }
    other => panic!("expected the weather result, got {other:?}"),
  }
  match &events[4] {
    AgentEvent::ToolResult {
      id,
      content,
      refusal: Some(ToolError::Unregistered { .. }),
      ..
    } => {
      assert_eq!(id, "c2");
      assert!(content.contains("error"));
    }
    other => panic!("expected the refusal, got {other:?}"),
  }
  assert_eq!(tokens(&events), "Let me check. It is 5 °C in Ghent.");

  let outcome = done(&events);
  assert_eq!(outcome.response.content, "It is 5 °C in Ghent.");
  assert_eq!((outcome.steps, outcome.tool_calls), (2, 2));
  assert_eq!(outcome.usage, Usage::new(30, 7));
  assert_eq!(outcome.refusals.len(), 1);
  assert_eq!(runs.load(Ordering::SeqCst), 1);
  // The second request carried the assistant turn and both results, like the buffered loop.
  let second = &model.requests()[1];
  let roles: Vec<ChatRole> = second.messages.iter().map(|m| m.role).collect();
  assert_eq!(
    roles,
    vec![
      ChatRole::User,
      ChatRole::Assistant,
      ChatRole::Tool,
      ChatRole::Tool
    ]
  );
  assert_eq!(second.messages[1].content, "Let me check. ");
  assert_eq!(second.messages[2].content, r#"{"celsius":5}"#);
  assert_eq!(outcome.messages, second.messages);
}

#[test]
fn stream_and_run_agree_on_the_outcome() {
  let script = || {
    ScriptedModel::new()
      .respond(
        ChatResponse::text("")
          .with_tool_calls(vec![ToolCall::new(
            "c1",
            "weather",
            json!({"name": "Ghent"}),
          )])
          .with_usage(Usage::new(1, 2)),
      )
      .respond(ChatResponse::text("5 °C").with_usage(Usage::new(3, 4)))
  };
  let lp = ToolLoop::new(weather(Arc::new(AtomicUsize::new(0))));
  let buffered = lp
    .run_with(
      script().service(),
      ChatRequest::user("m", "Weather in Ghent?"),
    )
    .block_on()
    .into_result()
    .expect("run");
  let (events, err) = run_events(&lp, &script());
  assert_eq!(err, None);
  let streamed = done(&events);
  assert_eq!(streamed.response.content, buffered.response.content);
  assert_eq!(streamed.messages, buffered.messages);
  assert_eq!(
    (streamed.steps, streamed.tool_calls, streamed.usage),
    (buffered.steps, buffered.tool_calls, buffered.usage)
  );
}

#[test]
fn stream_enforces_the_step_budget() {
  let runs = Arc::new(AtomicUsize::new(0));
  let model = ScriptedModel::new()
    .tool_call("c1", "weather", json!({"name": "Ghent"}))
    .tool_call("c2", "weather", json!({"name": "Paris"}))
    .tool_call("c3", "weather", json!({"name": "Rome"}))
    .reply("unreachable");
  let lp = ToolLoop::new(weather(Arc::clone(&runs)))
    .with_budget(ToolLoopBudget::default().with_max_steps(2));
  let (events, err) = run_events(&lp, &model);
  assert_eq!(
    err,
    Some(AiError::LimitExceeded {
      limit: "tool_loop_steps",
      max: 2
    })
  );
  // Step 1's call ran; step 2's call was never announced nor run, and no third model call
  // was made.
  let calls: Vec<&AgentEvent> = events
    .iter()
    .filter(|e| matches!(e, AgentEvent::ToolCall(_)))
    .collect();
  assert_eq!(calls.len(), 1);
  assert!(!events.iter().any(|e| matches!(e, AgentEvent::Done(_))));
  assert_eq!(runs.load(Ordering::SeqCst), 1);
  assert_eq!(model.requests().len(), 2);
  assert_eq!(model.remaining(), 2);
}

#[test]
fn stream_enforces_the_tool_call_budget_before_any_call_runs() {
  let runs = Arc::new(AtomicUsize::new(0));
  let model = ScriptedModel::new().respond(ChatResponse::text("").with_tool_calls(vec![
    ToolCall::new("c1", "weather", json!({"name": "a"})),
    ToolCall::new("c2", "weather", json!({"name": "b"})),
    ToolCall::new("c3", "weather", json!({"name": "c"})),
  ]));
  let lp = ToolLoop::new(weather(Arc::clone(&runs)))
    .with_budget(ToolLoopBudget::default().with_max_tool_calls(2));
  let (events, err) = run_events(&lp, &model);
  assert_eq!(
    err,
    Some(AiError::LimitExceeded {
      limit: "tool_loop_tool_calls",
      max: 2
    })
  );
  assert!(events.is_empty(), "nothing announced: {events:?}");
  assert_eq!(runs.load(Ordering::SeqCst), 0);
}

#[test]
fn stream_enforces_the_duration_budget_and_output_cap() {
  // A tool output over the cap is refused and fed back; the run goes on.
  let model = ScriptedModel::new()
    .tool_call("c1", "weather", json!({"name": "Ghent"}))
    .reply("done");
  let lp = ToolLoop::new(weather(Arc::new(AtomicUsize::new(0))))
    .with_budget(ToolLoopBudget::default().with_max_tool_output_bytes(4));
  let (events, err) = run_events(&lp, &model);
  assert_eq!(err, None);
  assert_eq!(
    done(&events).refusals,
    vec![ToolError::OutputTooLarge {
      tool: "weather".into(),
      max: 4
    }]
  );

  // A tool that outlives the run's time budget is interrupted and fails the stream.
  let slow = Tool::new("slow", "Sleeps", |_: City| -> Effect<Weather, String> {
    sleep(Duration::from_secs(30)).map(|()| Weather { celsius: 0 })
  });
  let model = ScriptedModel::new()
    .tool_call("c1", "slow", json!({"name": "x"}))
    .reply("unreachable");
  let lp = ToolLoop::new(ToolSet::new().with(slow).expect("slow"))
    .with_budget(ToolLoopBudget::default().with_max_duration(Duration::from_millis(50)));
  let (events, err) = run_events(&lp, &model);
  assert_eq!(
    err,
    Some(AiError::LimitExceeded {
      limit: "tool_loop_duration_ms",
      max: 50
    })
  );
  assert_eq!(events.len(), 1, "only the call was announced: {events:?}");
}

#[test]
fn stream_reads_the_model_from_the_environment_and_passes_model_errors() {
  let model = ScriptedModel::new().fail(AiError::Unauthorized);
  let lp = ToolLoop::new(ToolSet::new());
  let err = lp
    .stream::<HCons<LanguageModelService, HNil>, _>(ChatRequest::user("m", "hi"))
    .flat_map(|events| events.run_collect().narrow())
    .provide_layer(model.layer::<AiError>())
    .block_on()
    .into_result()
    .map_err(|c| c.fail_option().expect("typed"))
    .unwrap_err();
  assert_eq!(err, AiError::Unauthorized);
}

#[cfg(all(feature = "openai", feature = "anthropic"))]
mod vendors {
  use super::*;

  use id_effect::{Exit, Stream};
  use id_effect_ai::{AiConfig, AnthropicLanguageModel, OpenAiLanguageModel};
  use id_effect_platform::http::HttpClientConfig;
  use id_effect_tokio::TokioRuntime;
  use wiremock::matchers::{body_partial_json, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  async fn run<A: Send + 'static>(eff: Effect<A, AiError>) -> Exit<A, AiError> {
    TokioRuntime::current().expect("tokio").run(eff).await
  }

  fn config(uri: &str) -> AiConfig {
    AiConfig::default()
      .with_openai_api_key("k")
      .with_openai_base_url(uri)
      .with_anthropic_api_key("k")
      .with_anthropic_base_url(uri)
      .with_http(HttpClientConfig::default().allow_hosts(["127.0.0.1"]))
  }

  fn sse(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200)
      .insert_header("content-type", "text/event-stream")
      .set_body_string(body)
  }

  async fn collect(events: Stream<AgentEvent, AiError>) -> Vec<AgentEvent> {
    run(events.run_collect())
      .await
      .into_result()
      .expect("events")
  }

  #[tokio::test]
  async fn streamed_tool_loop_over_openai_sse() {
    let server = MockServer::start().await;
    let first = [
      json!({"choices": [{"delta": {"content": "Checking. "}}]}),
      json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "weather", "arguments": ""}}]}}]}),
      json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{\"name\":"}}]}}]}),
      json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"Ghent\"}"}}]}}]}),
      json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
      json!({"choices": [], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}),
    ];
    let second = [
      json!({"choices": [{"delta": {"content": "5 °C"}, "finish_reason": "stop"}]}),
      json!({"choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 2}}),
    ];
    let body = |events: &[serde_json::Value]| {
      events
        .iter()
        .map(|e| format!("data: {e}\n\n"))
        .chain(["data: [DONE]\n\n".to_string()])
        .collect::<String>()
    };
    Mock::given(method("POST"))
      .and(path("/v1/chat/completions"))
      .and(body_partial_json(
        json!({"stream": true, "stream_options": {"include_usage": true}}),
      ))
      .respond_with(sse(body(&first)))
      .up_to_n_times(1)
      .mount(&server)
      .await;
    Mock::given(method("POST"))
      .and(path("/v1/chat/completions"))
      .respond_with(sse(body(&second)))
      .mount(&server)
      .await;
    let runs = Arc::new(AtomicUsize::new(0));
    let model: LanguageModelService =
      Arc::new(OpenAiLanguageModel::from_config(&config(&server.uri())).expect("openai"));
    let events = collect(
      ToolLoop::new(weather(Arc::clone(&runs))).stream_with(model, ChatRequest::user("gpt", "?")),
    )
    .await;
    assert_eq!(
      events[1],
      AgentEvent::ToolCall(ToolCall::new("call_1", "weather", json!({"name": "Ghent"})))
    );
    assert_eq!(tokens(&events), "Checking. 5 °C");
    let outcome = done(&events);
    assert_eq!(outcome.response.content, "5 °C");
    assert_eq!(outcome.usage, Usage::new(16, 5));
    assert_eq!(outcome.response.stop_reason.as_deref(), Some("stop"));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
  }

  #[tokio::test]
  async fn streamed_tool_loop_over_anthropic_sse() {
    let server = MockServer::start().await;
    let first = [
      json!({"type": "message_start", "message": {"usage": {"input_tokens": 4, "output_tokens": 1}}}),
      json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
      json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Let me check."}}),
      json!({"type": "content_block_stop", "index": 0}),
      json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "weather", "input": {}}}),
      json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"name\": \"Gh"}}),
      json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "ent\"}"}}),
      json!({"type": "content_block_stop", "index": 1}),
      json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 6}}),
      json!({"type": "message_stop"}),
    ];
    let second = [
      json!({"type": "message_start", "message": {"usage": {"input_tokens": 8, "output_tokens": 1}}}),
      json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "5 °C in Ghent"}}),
      json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
      json!({"type": "message_stop"}),
    ];
    let body = |events: &[serde_json::Value]| {
      events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or("")))
        .collect::<String>()
    };
    Mock::given(method("POST"))
      .and(path("/v1/messages"))
      .respond_with(sse(body(&first)))
      .up_to_n_times(1)
      .mount(&server)
      .await;
    Mock::given(method("POST"))
      .and(path("/v1/messages"))
      .respond_with(sse(body(&second)))
      .mount(&server)
      .await;
    let runs = Arc::new(AtomicUsize::new(0));
    let model: LanguageModelService =
      Arc::new(AnthropicLanguageModel::from_config(&config(&server.uri())).expect("anthropic"));
    let events = collect(
      ToolLoop::new(weather(Arc::clone(&runs)))
        .stream_with(model, ChatRequest::user("claude", "?")),
    )
    .await;
    assert_eq!(
      events[1],
      AgentEvent::ToolCall(ToolCall::new(
        "toolu_1",
        "weather",
        json!({"name": "Ghent"})
      ))
    );
    assert_eq!(tokens(&events), "Let me check.5 °C in Ghent");
    let outcome = done(&events);
    assert_eq!(outcome.response.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(outcome.usage, Usage::new(12, 8));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    // The second request echoed the tool_use block and its result.
    let sent: Vec<serde_json::Value> = server
      .received_requests()
      .await
      .expect("recorded")
      .iter()
      .map(|r| serde_json::from_slice(&r.body).expect("json"))
      .collect();
    let msgs = sent[1]["messages"].as_array().expect("messages");
    assert_eq!(msgs[1]["content"][1]["type"], "tool_use");
    assert_eq!(msgs[2]["content"][0]["tool_use_id"], "toolu_1");
  }
}

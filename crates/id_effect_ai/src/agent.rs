//! The bounded agent loop (`feature = "tools"`): model → tools → model until the model answers
//! without asking for a tool, under the budgets and rules of ADR 0015 D9.
//!
//! [`ToolLoop`] sends the request with the definitions of its [`ToolSet`]; when the reply asks
//! for tools, each call goes through [`ToolSet::invoke`] under the loop's [`ToolPolicy`] and its
//! result (or its refusal, as `{"error": ...}`) is fed back as a [`ChatRole::Tool`] message.
//! A refusal never aborts the loop: the model sees it and can recover. Only these end a loop
//! with an error:
//!
//! - the model call fails ([`AiError`] of the adapter);
//! - the reply still asks for tools after [`ToolLoopBudget::max_steps`] model calls
//!   ([`AiError::LimitExceeded`] `tool_loop_steps`; the last calls do not run);
//! - a reply would take the run past [`ToolLoopBudget::max_tool_calls`]
//!   (`tool_loop_tool_calls`; none of that reply's calls run);
//! - the whole run exceeds [`ToolLoopBudget::max_duration`] (`tool_loop_duration_ms`; the
//!   running model or tool call is interrupted).
//!
//! Defaults: 8 steps, 32 tool calls, 60 s, 64 KiB per tool output; each is configurable and
//! none can be made infinite.
//!
//! [`ToolLoop::stream_with`] (and [`ToolLoop::stream`]) run the same loop over streamed
//! completions and yield [`AgentEvent`]s as it goes: [`AgentEvent::Token`] for each text delta,
//! [`AgentEvent::ToolCall`] and [`AgentEvent::ToolResult`] for each call, and
//! [`AgentEvent::Done`] with the [`ToolLoopOutcome`] last. Every bound above applies unchanged;
//! a bound that trips fails the stream with the same error.
//!
//! ```
//! use id_effect::{Effect, Schema, succeed};
//! use id_effect_ai::agent::ToolLoop;
//! use id_effect_ai::testing::ScriptedModel;
//! use id_effect_ai::tools::{Tool, ToolSet};
//! use id_effect_ai::ChatRequest;
//!
//! #[derive(Clone, Debug, Schema)]
//! struct City { name: String }
//! #[derive(Clone, Debug, Schema)]
//! struct Weather { celsius: i64 }
//!
//! let weather = Tool::new("weather", "Current weather in a city", |_c: City| -> Effect<Weather, String> {
//!   succeed(Weather { celsius: 21 })
//! });
//! let model = ScriptedModel::new()
//!   .tool_call("c1", "weather", serde_json::json!({ "name": "Ghent" }))
//!   .reply("It is 21 °C in Ghent.");
//!
//! let outcome = ToolLoop::new(ToolSet::new().with(weather).expect("tool"))
//!   .run_with(model.service(), ChatRequest::user("m", "Weather in Ghent?"))
//!   .block_on()
//!   .into_result()
//!   .expect("loop");
//! assert_eq!(outcome.response.content, "It is 21 °C in Ghent.");
//! assert_eq!((outcome.steps, outcome.tool_calls), (2, 1));
//! // The tool's output went back to the model as a tool message.
//! assert_eq!(model.requests()[1].messages.last().unwrap().content, r#"{"celsius":21}"#);
//! ```

use std::collections::VecDeque;
use std::time::Duration;

use id_effect::time::Instant;
use id_effect::{Effect, HList, Selector, Stream, fail, need, succeed};

use crate::chat::{ChatMessage, ChatRequest, ChatResponse, LanguageModelService, ToolCall, Usage};
use crate::error::AiError;
use crate::http_util::from_result;
use crate::stream::{CompletionChunk, StreamAccumulator};
use crate::tools::{DEFAULT_MAX_TOOL_OUTPUT_BYTES, ToolError, ToolPolicy, ToolSet};

#[cfg(doc)]
use crate::chat::ChatRole;

/// The finite budgets of one [`ToolLoop`] run (ADR 0015 D9). Every setter keeps its value at
/// least 1 (1 ms for the duration): no budget is infinite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToolLoopBudget {
  /// Model calls per run.
  pub max_steps: u32,
  /// Tool calls per run, over all steps.
  pub max_tool_calls: u32,
  /// Wall time of the whole run.
  pub max_duration: Duration,
  /// Cap on one tool output's JSON text.
  pub max_tool_output_bytes: usize,
}

impl ToolLoopBudget {
  /// Default [`max_steps`](Self::max_steps): 8.
  pub const DEFAULT_MAX_STEPS: u32 = 8;
  /// Default [`max_tool_calls`](Self::max_tool_calls): 32.
  pub const DEFAULT_MAX_TOOL_CALLS: u32 = 32;
  /// Default [`max_duration`](Self::max_duration): 60 s.
  pub const DEFAULT_MAX_DURATION: Duration = Duration::from_secs(60);
  /// Default [`max_tool_output_bytes`](Self::max_tool_output_bytes): 64 KiB.
  pub const DEFAULT_MAX_TOOL_OUTPUT_BYTES: usize = DEFAULT_MAX_TOOL_OUTPUT_BYTES;

  /// Replaces [`max_steps`](Self::max_steps) (at least 1).
  #[must_use]
  pub fn with_max_steps(mut self, n: u32) -> Self {
    self.max_steps = n.max(1);
    self
  }

  /// Replaces [`max_tool_calls`](Self::max_tool_calls) (at least 1).
  #[must_use]
  pub fn with_max_tool_calls(mut self, n: u32) -> Self {
    self.max_tool_calls = n.max(1);
    self
  }

  /// Replaces [`max_duration`](Self::max_duration) (at least 1 ms).
  #[must_use]
  pub fn with_max_duration(mut self, d: Duration) -> Self {
    self.max_duration = d.max(Duration::from_millis(1));
    self
  }

  /// Replaces [`max_tool_output_bytes`](Self::max_tool_output_bytes) (at least 1).
  #[must_use]
  pub fn with_max_tool_output_bytes(mut self, n: usize) -> Self {
    self.max_tool_output_bytes = n.max(1);
    self
  }
}

impl Default for ToolLoopBudget {
  fn default() -> Self {
    Self {
      max_steps: Self::DEFAULT_MAX_STEPS,
      max_tool_calls: Self::DEFAULT_MAX_TOOL_CALLS,
      max_duration: Self::DEFAULT_MAX_DURATION,
      max_tool_output_bytes: Self::DEFAULT_MAX_TOOL_OUTPUT_BYTES,
    }
  }
}

/// The result of a [`ToolLoop`] run.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ToolLoopOutcome {
  /// The model's final reply (it asked for no tool).
  pub response: ChatResponse,
  /// The conversation sent with the last model call: the request's messages, then each
  /// assistant tool-call turn and its tool results.
  pub messages: Vec<ChatMessage>,
  /// Model calls made.
  pub steps: u32,
  /// Tool calls the model asked for and the loop answered (run or refused).
  pub tool_calls: u32,
  /// Every refused or failed tool call, in order (each was fed back to the model).
  pub refusals: Vec<ToolError>,
  /// Token usage summed over the steps.
  pub usage: Usage,
}

/// A bounded model → tool → model loop over a [`ToolSet`] (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct ToolLoop {
  tools: ToolSet,
  policy: ToolPolicy,
  budget: ToolLoopBudget,
}

/// The state carried from one step to the next.
struct Run {
  tools: ToolSet,
  policy: ToolPolicy,
  budget: ToolLoopBudget,
  model: LanguageModelService,
  req: ChatRequest,
  steps: u32,
  tool_calls: u32,
  refusals: Vec<ToolError>,
  usage: Usage,
}

impl ToolLoop {
  /// A loop over `tools` with the default [`ToolPolicy`] (no writes) and [`ToolLoopBudget`].
  pub fn new(tools: ToolSet) -> Self {
    Self {
      tools,
      ..Self::default()
    }
  }

  /// Replaces the policy (for example `ToolPolicy::default().allow_writes()`).
  #[must_use]
  pub fn with_policy(mut self, policy: ToolPolicy) -> Self {
    self.policy = policy;
    self
  }

  /// Replaces the budget.
  #[must_use]
  pub fn with_budget(mut self, budget: ToolLoopBudget) -> Self {
    self.budget = budget;
    self
  }

  /// The tools.
  pub fn tools(&self) -> &ToolSet {
    &self.tools
  }

  /// The policy.
  pub fn policy(&self) -> &ToolPolicy {
    &self.policy
  }

  /// The budget.
  pub fn budget(&self) -> &ToolLoopBudget {
    &self.budget
  }

  /// Runs the loop against `model`. The request's [`tools`](ChatRequest::tools) are replaced by
  /// this loop's definitions, so the model is offered exactly the tools that can run.
  pub fn run_with(
    &self,
    model: LanguageModelService,
    req: ChatRequest,
  ) -> Effect<ToolLoopOutcome, AiError> {
    let max = self.budget.max_duration;
    let run = Run {
      tools: self.tools.clone(),
      policy: self.policy,
      budget: self.budget,
      model,
      req: req.with_tools(self.tools.definitions()),
      steps: 0,
      tool_calls: 0,
      refusals: Vec::new(),
      usage: Usage::default(),
    };
    step(run).timeout_fail(max, move || duration_exceeded(max))
  }

  /// The run as a stream of [`AgentEvent`]s against `model`: the model's text deltas
  /// ([`AgentEvent::Token`]), each tool call it asks for and its result
  /// ([`AgentEvent::ToolCall`], [`AgentEvent::ToolResult`]), and last [`AgentEvent::Done`] with
  /// the same [`ToolLoopOutcome`] [`run_with`](Self::run_with) returns. Each step calls
  /// [`LanguageModel::complete_stream`](crate::LanguageModel::complete_stream) and folds the
  /// chunks with [`StreamAccumulator`].
  ///
  /// Every bound of [`run_with`](Self::run_with) holds: the step and tool-call budgets fail the
  /// stream with the same [`AiError::LimitExceeded`] before any call of the offending reply is
  /// announced or run, tool outputs are capped, and refusals are fed back. The duration budget
  /// starts at the first pull and covers the whole run, including the time the consumer takes
  /// between pulls; a pull that would pass it is interrupted and fails the stream with
  /// `tool_loop_duration_ms`. Nothing runs until the stream is pulled.
  pub fn stream_with(
    &self,
    model: LanguageModelService,
    req: ChatRequest,
  ) -> Stream<AgentEvent, AiError> {
    let state = StreamRun {
      run: Run {
        tools: self.tools.clone(),
        policy: self.policy,
        budget: self.budget,
        model,
        req: req.with_tools(self.tools.definitions()),
        steps: 0,
        tool_calls: 0,
        refusals: Vec::new(),
        usage: Usage::default(),
      },
      phase: Phase::Call,
      ready: VecDeque::new(),
      deadline: None,
    };
    Stream::unfold_effect(state, next_event)
  }

  /// [`stream_with`](Self::stream_with) against the [`LanguageModelService`] in the
  /// environment.
  pub fn stream<R, I>(&self, req: ChatRequest) -> Effect<Stream<AgentEvent, AiError>, AiError, R>
  where
    R: Selector<LanguageModelService, I> + HList,
  {
    let this = self.clone();
    need::<LanguageModelService>()
      .map(move |model| this.stream_with(LanguageModelService::clone(&model), req))
  }

  /// Runs the loop against the [`LanguageModelService`] in the environment.
  pub fn run<R, I>(&self, req: ChatRequest) -> Effect<ToolLoopOutcome, AiError, R>
  where
    R: Selector<LanguageModelService, I> + HList,
  {
    let this = self.clone();
    need::<LanguageModelService>().flat_map(move |model| {
      this
        .run_with(LanguageModelService::clone(&model), req)
        .narrow()
    })
  }
}

impl Run {
  /// Records a model reply: its usage, then, when it asks for tools, the step and tool-call
  /// budgets and the assistant turn. Returns the calls to answer (empty: the final answer).
  fn take_reply(&mut self, resp: &ChatResponse) -> Result<Vec<ToolCall>, AiError> {
    self.usage = self.usage.saturating_add(resp.usage);
    if resp.tool_calls.is_empty() {
      return Ok(Vec::new());
    }
    if self.steps >= self.budget.max_steps {
      return Err(AiError::LimitExceeded {
        limit: "tool_loop_steps",
        max: u64::from(self.budget.max_steps),
      });
    }
    let asked = u32::try_from(resp.tool_calls.len()).unwrap_or(u32::MAX);
    if self.tool_calls.saturating_add(asked) > self.budget.max_tool_calls {
      return Err(AiError::LimitExceeded {
        limit: "tool_loop_tool_calls",
        max: u64::from(self.budget.max_tool_calls),
      });
    }
    self.tool_calls += asked;
    self.req.messages.push(ChatMessage::assistant_tool_calls(
      resp.content.clone(),
      resp.tool_calls.clone(),
    ));
    Ok(resp.tool_calls.clone())
  }

  /// The outcome of a run whose model gave the final answer `response` (the conversation and
  /// refusals move into it).
  fn outcome(&mut self, response: ChatResponse) -> ToolLoopOutcome {
    ToolLoopOutcome {
      response,
      messages: std::mem::take(&mut self.req.messages),
      steps: self.steps,
      tool_calls: self.tool_calls,
      refusals: std::mem::take(&mut self.refusals),
      usage: self.usage,
    }
  }

  /// Runs `call` under the policy and output cap; a refusal is a value, never a failure.
  fn invoke(&self, call: &ToolCall) -> Effect<Result<String, ToolError>, AiError> {
    self
      .tools
      .invoke(call, &self.policy, self.budget.max_tool_output_bytes)
      .map(|out| Ok(out.text))
      .catch(|refusal| succeed(Err(refusal)))
  }

  /// Appends the result of call `id` as a tool message (a refusal as its model text, also kept
  /// in `refusals`). Returns the text sent and the refusal.
  fn record(
    &mut self,
    id: String,
    result: Result<String, ToolError>,
  ) -> (String, Option<ToolError>) {
    let (text, refusal) = match result {
      Ok(text) => (text, None),
      Err(refusal) => {
        self.refusals.push(refusal.clone());
        (refusal.to_model_text(), Some(refusal))
      }
    };
    self
      .req
      .messages
      .push(ChatMessage::tool_result(id, text.clone()));
    (text, refusal)
  }
}

/// The run-duration failure for `max`.
fn duration_exceeded(max: Duration) -> AiError {
  AiError::LimitExceeded {
    limit: "tool_loop_duration_ms",
    max: u64::try_from(max.as_millis()).unwrap_or(u64::MAX),
  }
}

/// One model call, then (when it asks for tools) its tool calls and the next step.
fn step(mut run: Run) -> Effect<ToolLoopOutcome, AiError> {
  run.steps += 1;
  run
    .model
    .complete(run.req.clone())
    .flat_map(move |resp| match run.take_reply(&resp) {
      Err(e) => fail(e),
      Ok(calls) if calls.is_empty() => succeed(run.outcome(resp)),
      Ok(calls) => answer(run, calls.into_iter().rev().collect()).flat_map(step),
    })
}

/// Runs `pending` (in reverse order: the next call is last) and appends each result.
fn answer(run: Run, mut pending: Vec<ToolCall>) -> Effect<Run, AiError> {
  let Some(call) = pending.pop() else {
    return succeed(run);
  };
  run.invoke(&call).flat_map(move |result| {
    let mut run = run;
    run.record(call.id, result);
    answer(run, pending)
  })
}

/// One event of a streamed [`ToolLoop`] run ([`ToolLoop::stream_with`]).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AgentEvent {
  /// A text delta of the model's current reply (of an intermediate step too: a model may write
  /// before asking for a tool).
  Token(String),
  /// A tool call the model asked for, once its reply is complete and the budgets allow it; it
  /// runs next.
  ToolCall(ToolCall),
  /// The result of a tool call, as fed back to the model.
  #[non_exhaustive]
  ToolResult {
    /// The [`ToolCall::id`] it answers.
    id: String,
    /// The tool name.
    name: String,
    /// The text sent to the model: the tool's JSON output, or the refusal's `{"error": ...}`.
    content: String,
    /// The refusal, when the call was refused or failed.
    refusal: Option<ToolError>,
  },
  /// The run ended with the model's final answer: the same outcome
  /// [`ToolLoop::run_with`] returns. It is the last event.
  Done(Box<ToolLoopOutcome>),
}

/// Where a streamed run is.
enum Phase {
  /// The next step: open a model stream.
  Call,
  /// Reading the current model stream.
  Reading {
    chunks: Stream<CompletionChunk, AiError>,
    acc: StreamAccumulator,
  },
  /// Answering the reply's tool calls (in reverse order: the next call is last).
  Tools(Vec<ToolCall>),
  /// The final answer was given.
  Finished,
}

/// The state of a streamed run between pulls.
struct StreamRun {
  run: Run,
  phase: Phase,
  /// Events produced and not yet pulled.
  ready: VecDeque<AgentEvent>,
  /// When the run must end, set on the first pull.
  deadline: Option<Instant>,
}

impl StreamRun {
  /// Records the complete reply of the current step: the final answer ends the run, tool calls
  /// (within the budgets) are announced and answered next.
  fn reply(mut self, resp: ChatResponse) -> Result<Self, AiError> {
    let calls = self.run.take_reply(&resp)?;
    if calls.is_empty() {
      self.phase = Phase::Finished;
      self
        .ready
        .push_back(AgentEvent::Done(Box::new(self.run.outcome(resp))));
      return Ok(self);
    }
    self
      .ready
      .extend(calls.iter().cloned().map(AgentEvent::ToolCall));
    self.phase = Phase::Tools(calls.into_iter().rev().collect());
    Ok(self)
  }
}

/// The next event of a streamed run, advancing it (under what remains of its duration budget)
/// until one is ready.
fn next_event(mut s: StreamRun) -> Effect<Option<(AgentEvent, StreamRun)>, AiError> {
  if let Some(event) = s.ready.pop_front() {
    return succeed(Some((event, s)));
  }
  if matches!(s.phase, Phase::Finished) {
    return succeed(None);
  }
  let max = s.run.budget.max_duration;
  let deadline = *s.deadline.get_or_insert_with(|| Instant::now() + max);
  let remaining = deadline.saturating_duration_since(Instant::now());
  if remaining.is_zero() {
    return fail(duration_exceeded(max));
  }
  advance(s)
    .timeout_fail(remaining, move || duration_exceeded(max))
    .flat_map(next_event)
}

/// One move of a streamed run: open the next model stream, read one chunk of it, or answer one
/// tool call.
fn advance(mut s: StreamRun) -> Effect<StreamRun, AiError> {
  match std::mem::replace(&mut s.phase, Phase::Finished) {
    Phase::Call => {
      s.run.steps += 1;
      s.run
        .model
        .complete_stream(s.run.req.clone())
        .map(move |chunks| {
          s.phase = Phase::Reading {
            chunks,
            acc: StreamAccumulator::new(),
          };
          s
        })
    }
    Phase::Reading { chunks, mut acc } => chunks.next_chunk().flat_map(move |next| {
      let Some((chunk, rest)) = next else {
        return from_result(s.reply(acc.finish()));
      };
      for c in chunk.into_vec() {
        acc.push(&c);
        if !c.delta.is_empty() {
          s.ready.push_back(AgentEvent::Token(c.delta));
        }
      }
      if acc.is_done() {
        // The reply is complete: the rest of the stream is dropped (closed).
        return from_result(s.reply(acc.finish()));
      }
      s.phase = Phase::Reading { chunks: rest, acc };
      succeed(s)
    }),
    Phase::Tools(mut pending) => {
      let Some(call) = pending.pop() else {
        s.phase = Phase::Call;
        return succeed(s);
      };
      s.run.invoke(&call).map(move |result| {
        let (content, refusal) = s.run.record(call.id.clone(), result);
        s.ready.push_back(AgentEvent::ToolResult {
          id: call.id,
          name: call.name,
          content,
          refusal,
        });
        s.phase = if pending.is_empty() {
          Phase::Call
        } else {
          Phase::Tools(pending)
        };
        s
      })
    }
    Phase::Finished => succeed(s),
  }
}
#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn budgets_are_finite_and_at_least_one() {
    let b = ToolLoopBudget::default();
    assert_eq!(
      (b.max_steps, b.max_tool_calls, b.max_tool_output_bytes),
      (8, 32, 64 * 1024)
    );
    assert_eq!(b.max_duration, Duration::from_secs(60));
    let b = b
      .with_max_steps(0)
      .with_max_tool_calls(0)
      .with_max_tool_output_bytes(0)
      .with_max_duration(Duration::ZERO);
    assert_eq!(
      (b.max_steps, b.max_tool_calls, b.max_tool_output_bytes),
      (1, 1, 1)
    );
    assert_eq!(b.max_duration, Duration::from_millis(1));
  }

  #[test]
  fn accessors_return_the_configuration() {
    let lp = ToolLoop::new(ToolSet::new())
      .with_policy(ToolPolicy::default().allow_writes())
      .with_budget(ToolLoopBudget::default().with_max_steps(2));
    assert!(lp.tools().is_empty());
    assert!(lp.policy().writes_allowed());
    assert_eq!(lp.budget().max_steps, 2);
  }
}

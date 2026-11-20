---
title: "id_effect_ai streaming tool loop, richer ChatRequest, Anthropic prompt caching: e13-ai-streaming-loop"
slug: e13-ai-streaming-loop
mode: heavy
work_type: spec-slice
risk_class: medium
version: 1
acceptance_criteria:
  - "`ChatRequest` gains `temperature`, `tool_choice` and vendor-native JSON mode where it exists, with the Schema repair loop as fallback."
  - "`CompletionChunk` carries tool-call deltas and usage."
  - "`ToolLoop::stream` yields `AgentEvent::{Token, ToolCall, ToolResult, Done}` and keeps every existing bound."
  - "The Anthropic vendor supports prompt caching headers."
  - "`ScriptedModel` supports the streaming path."
  - "Gate: `moon run :test`; scripted streaming tests."
  - "Owns: crates/id_effect_ai/src/{chat.rs,stream.rs,agent.rs,structured.rs,vendors/anthropic/*,testing.rs}."
---

# e13-ai-streaming-loop

Leaf of `.maestro/specs/releases/0.13.1.md` (id_effect 0.13.1 "Portable"), mirrored from `/data/Code/rust/heimdall/.maestro/missions/heimdall-platform.plan.md` (there named for 0.15.0; renamed to 0.13.1 by owner decision 2026-11-20).

Wave 2. Blocked by: p0-checkout-reconcile.

// Adapter-translation tests: the OpenAI chat-completions shapes <-> the
// normalized LlmResponse/MessageParam shapes the agent loop uses. Keeps the
// glue protocol-blind (SPEC.md vendor stance).
import test from "node:test";
import assert from "node:assert/strict";
import type Anthropic from "@anthropic-ai/sdk";
import type OpenAI from "openai";
import { toOpenAiMessages, fromOpenAiChatCompletion } from "../src/glue/llm.ts";

test("toOpenAiMessages converts the Anthropic-shaped conversation", () => {
  const system = [{ type: "text" as const, text: "SYSTEM PROMPT" }];
  const messages: Anthropic.MessageParam[] = [
    { role: "user", content: '{"route_id":"orders.search"}' }, // envelope as a JSON string
    {
      role: "assistant",
      content: [
        { type: "text", text: "let me look" },
        { type: "tool_use", id: "tu_1", name: "search_orders", input: { q: "widget" } },
      ] as any,
    },
    {
      role: "user",
      content: [
        { type: "tool_result", tool_use_id: "tu_1", content: '{"count":1}' },
      ] as any,
    },
  ];
  const out = toOpenAiMessages(system, messages);
  assert.equal(out[0]!.role, "system");
  assert.equal((out[0] as { content: string }).content, "SYSTEM PROMPT");
  assert.equal(out[1]!.role, "user");
  assert.equal(out[2]!.role, "assistant");
  const assistant = out[2] as OpenAI.ChatCompletionMessageParam & { tool_calls?: Array<{ function: { arguments: string } }> };
  assert.equal(assistant.tool_calls?.length, 1);
  assert.deepEqual(JSON.parse(assistant.tool_calls![0]!.function.arguments), { q: "widget" });
  assert.equal(out[3]!.role, "tool");
  assert.equal((out[3] as { tool_call_id: string }).tool_call_id, "tu_1");
});

test("fromOpenAiChatCompletion normalizes tool_calls and finish reasons", () => {
  const res = {
    choices: [
      {
        message: {
          role: "assistant",
          content: null,
          tool_calls: [
            { id: "call_1", type: "function", function: { name: "cancel_order", arguments: '{"order_id":"ord_1"}' } },
          ],
        },
        finish_reason: "tool_calls",
      },
    ],
    usage: { prompt_tokens: 120, completion_tokens: 30, prompt_tokens_details: { cached_tokens: 100 } },
  } as unknown as OpenAI.ChatCompletion;
  const out = fromOpenAiChatCompletion(res);
  assert.equal(out.stop_reason, "tool_use");
  const tu = out.content.find((b) => b.type === "tool_use") as { id: string; name: string; input: Record<string, unknown> };
  assert.equal(tu.id, "call_1");
  assert.equal(tu.name, "cancel_order");
  assert.deepEqual(tu.input, { order_id: "ord_1" });
  assert.equal(out.usage.input_tokens, 120);
  assert.equal(out.usage.cache_read_input_tokens, 100);
  assert.equal(out.usage.output_tokens, 30);
});

test("fromOpenAiChatCompletion maps finish_reason: stop -> end_turn", () => {
  const res = {
    choices: [{ message: { role: "assistant", content: '{"status":200,"body":{}}' }, finish_reason: "stop" }],
    usage: { prompt_tokens: 1, completion_tokens: 1 },
  } as unknown as OpenAI.ChatCompletion;
  const out = fromOpenAiChatCompletion(res);
  assert.equal(out.stop_reason, "end_turn");
  assert.equal((out.content[0] as { text: string }).text, '{"status":200,"body":{}}');
});

test("fromOpenAiChatCompletion tolerates unparseable tool arguments", () => {
  const res = {
    choices: [
      { message: { role: "assistant", content: null, tool_calls: [{ id: "c", type: "function", function: { name: "t", arguments: "{not json" } }] }, finish_reason: "tool_calls" },
    ],
    usage: {},
  } as unknown as OpenAI.ChatCompletion;
  const out = fromOpenAiChatCompletion(res);
  const tu = out.content.find((b) => b.type === "tool_use") as { input: Record<string, unknown> };
  assert.ok("__unparseable_arguments" in tu.input);
});
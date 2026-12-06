// LLM provider abstraction. The glue talks to this interface only (SPEC.md §13:
// abstract the provider so we can swap it). The tool loop lives in agent.ts and
// is ours because the design requires per-request MCP tokens, a tool-round cap,
// no auto-retry on writes, and tracing of every call (SPEC.md §3, §8.3, §8.4).
//
// Two protocol adapters implement LlmClient:
//   - AnthropicLlm: Messages API (@anthropic-ai/sdk)
//   - OpenAiLlm:    chat-completions gateways (openai SDK, baseURL override)
// Both normalize to the same LlmResponse shape, so agent.ts is protocol-blind.
import Anthropic from "@anthropic-ai/sdk";
import OpenAI from "openai";
import { LLM_BASE_URL, LLM_AUTH_TOKEN, LLM_PROTOCOL } from "../config.ts";

export interface LlmCreateParams {
  model: string;
  max_tokens: number;
  system: Anthropic.TextBlockParam[];
  messages: Anthropic.MessageParam[];
  tools: Anthropic.Tool[];
}

export interface LlmCreateOpts {
  timeoutMs: number;
  maxRetries: number;
}

export interface LlmResponse {
  content: Anthropic.ContentBlock[];
  stop_reason: string | null;
  usage: {
    input_tokens: number;
    cache_creation_input_tokens?: number | null;
    cache_read_input_tokens?: number | null;
    output_tokens: number;
  };
}

export interface LlmClient {
  create(params: LlmCreateParams, opts: LlmCreateOpts): Promise<LlmResponse>;
}

export class AnthropicLlm implements LlmClient {
  #client: Anthropic;

  constructor() {
    // LLM_BASE_URL / LLM_AUTH_TOKEN override the SDK's defaults; when unset,
    // the SDK resolves credentials from the environment as usual.
    this.#client = new Anthropic({
      baseURL: LLM_BASE_URL || undefined,
      apiKey: LLM_AUTH_TOKEN || undefined,
    });
  }

  async create(params: LlmCreateParams, opts: LlmCreateOpts): Promise<LlmResponse> {
    const resp = await this.#client.messages.create(params, {
      timeout: opts.timeoutMs,
      maxRetries: opts.maxRetries,
    });
    return { content: resp.content, stop_reason: resp.stop_reason, usage: resp.usage };
  }
}

// --- OpenAI-protocol adapter (chat completions) -----------------------------

export function toOpenAiMessages(
  system: Anthropic.TextBlockParam[],
  messages: Anthropic.MessageParam[],
): OpenAI.ChatCompletionMessageParam[] {
  const out: OpenAI.ChatCompletionMessageParam[] = [];
  const sysText = system
    .map((b) => (typeof b === "string" ? b : b.text))
    .join("\n");
  if (sysText) out.push({ role: "system", content: sysText });

  for (const m of messages) {
    if (typeof m.content === "string") {
      out.push({ role: m.role as "user" | "assistant", content: m.content });
      continue;
    }
    const textParts: string[] = [];
    const toolCalls: OpenAI.ChatCompletionMessageToolCall[] = [];
    for (const block of m.content) {
      if (block.type === "text") {
        textParts.push(block.text);
      } else if (block.type === "tool_use") {
        toolCalls.push({
          id: block.id,
          type: "function",
          function: { name: block.name, arguments: JSON.stringify(block.input ?? {}) },
        });
      } else if (block.type === "tool_result") {
        // Anthropic packs tool_results into a user message; OpenAI wants one
        // role:"tool" message per result, immediately after the assistant turn.
        const content =
          typeof block.content === "string"
            ? block.content
            : JSON.stringify(block.content);
        out.push({ role: "tool", tool_call_id: block.tool_use_id, content });
      }
    }
    if (m.role === "assistant") {
      out.push({
        role: "assistant",
        content: textParts.join("") || null,
        ...(toolCalls.length > 0 ? { tool_calls: toolCalls } : {}),
      });
    } else if (textParts.length > 0) {
      out.push({ role: "user", content: textParts.join("") });
    }
  }
  return out;
}

export function fromOpenAiChatCompletion(res: OpenAI.ChatCompletion): LlmResponse {
  const choice = res.choices?.[0];
  const content: Anthropic.ContentBlock[] = [];
  const text = choice?.message?.content;
  if (typeof text === "string" && text !== "") {
    content.push({ type: "text", text } as unknown as Anthropic.ContentBlock);
  }
  for (const tc of choice?.message?.tool_calls ?? []) {
    if (tc.type !== "function") continue; // ChatCompletionMessageToolCall is a union
    let input: unknown = {};
    try {
      input = JSON.parse(tc.function.arguments || "{}");
    } catch {
      input = { __unparseable_arguments: tc.function.arguments };
    }
    content.push({ type: "tool_use", id: tc.id, name: tc.function.name, input } as unknown as Anthropic.ContentBlock);
  }
  const fr = choice?.finish_reason;
  const stop_reason =
    fr === "tool_calls" ? "tool_use"
    : fr === "length" ? "max_tokens"
    : fr === "content_filter" ? "refusal"
    : fr === "stop" ? "end_turn"
    : (fr ?? null);
  return {
    content,
    stop_reason,
    usage: {
      input_tokens: res.usage?.prompt_tokens ?? 0,
      cache_read_input_tokens: res.usage?.prompt_tokens_details?.cached_tokens ?? undefined,
      output_tokens: res.usage?.completion_tokens ?? 0,
    },
  };
}

export class OpenAiLlm implements LlmClient {
  #client: OpenAI;

  constructor(baseURL: string, apiKey: string) {
    this.#client = new OpenAI({ baseURL, apiKey });
  }

  async create(params: LlmCreateParams, opts: LlmCreateOpts): Promise<LlmResponse> {
    const body: OpenAI.ChatCompletionCreateParams = {
      model: params.model,
      max_tokens: params.max_tokens,
      messages: toOpenAiMessages(params.system, params.messages),
    };
    if (params.tools.length > 0) {
      body.tools = params.tools.map((t) => ({
        type: "function" as const,
        function: {
          name: t.name,
          description: t.description,
          parameters: t.input_schema as unknown as Record<string, unknown>,
        },
      }));
    }
    const res = await this.#client.chat.completions.create(body, {
      timeout: opts.timeoutMs,
      maxRetries: opts.maxRetries,
    });
    return fromOpenAiChatCompletion(res);
  }
}

// Provider selection from config (LLM_PROTOCOL / LLM_BASE_URL).
export function defaultLlm(): LlmClient {
  if (LLM_PROTOCOL === "openai") {
    if (!LLM_BASE_URL || !LLM_AUTH_TOKEN) {
      throw new Error("LLM_PROTOCOL=openai requires LLM_BASE_URL and LLM_AUTH_TOKEN");
    }
    return new OpenAiLlm(LLM_BASE_URL, LLM_AUTH_TOKEN);
  }
  return new AnthropicLlm();
}

export type FailureKind =
  | "invalid_output" // final block unparseable / schema-violating / truncated
  | "timeout" // glue -> LLM deadline exceeded (SPEC.md §5.3: 504)
  | "rounds_exceeded" // tool-round cap hit (SPEC.md §8.4)
  | "provider_error" // provider 429/5xx/network (SPEC.md §5.3)
  | "config_error"; // route references a tool that doesn't exist

export interface ClassifiedFailure {
  kind: FailureKind;
  detail: string;
  retryAfterSec?: number;
}

// Classify SDK errors most-specific-first (never string-match messages).
function headerOf(err: unknown, name: string): string | undefined {
  const headers = (err as { headers?: unknown })?.headers;
  if (!headers) return undefined;
  if (typeof (headers as Headers).get === "function") {
    return (headers as Headers).get(name) ?? undefined;
  }
  const rec = headers as Record<string, string | string[] | undefined>;
  const v = rec[name];
  return Array.isArray(v) ? v[0] : v;
}

export function classifyLlmError(err: unknown): ClassifiedFailure {
  // Both SDKs raise a RateLimitError / APIConnectionError / APIError family;
  // check most-specific first, across providers.
  const rateLimited =
    err instanceof Anthropic.RateLimitError || err instanceof OpenAI.RateLimitError;
  const connection =
    err instanceof Anthropic.APIConnectionError || err instanceof OpenAI.APIConnectionError;
  const apiError = err instanceof Anthropic.APIError || err instanceof OpenAI.APIError;
  if (rateLimited) {
    const retryAfter = Number(headerOf(err, "retry-after"));
    return { kind: "provider_error", detail: "provider rate limited", retryAfterSec: Number.isFinite(retryAfter) ? retryAfter : undefined };
  }
  if (connection) {
    return { kind: "timeout", detail: "connection error or timeout reaching the provider" };
  }
  if (apiError) {
    const status = (err as { status?: number }).status ?? 0;
    if (status >= 500) return { kind: "provider_error", detail: `provider ${status}` };
    return { kind: "provider_error", detail: `provider error ${status}: ${(err as Error).message}` };
  }
  return { kind: "provider_error", detail: String((err as Error)?.message ?? err) };
}

// Deterministic mock for the golden/adversarial test suites. Scripted responses
// are shifted off a queue; every create() call is recorded for assertions.
export class MockLlm implements LlmClient {
  #queue: LlmResponse[];
  readonly calls: LlmCreateParams[] = [];

  constructor(responses: LlmResponse[] = []) {
    this.#queue = [...responses];
  }

  reset(responses: LlmResponse[]): void {
    this.#queue = [...responses];
  }

  async create(params: LlmCreateParams, _opts: LlmCreateOpts): Promise<LlmResponse> {
    this.calls.push(params);
    const next = this.#queue.shift();
    if (!next) {
      throw new Error("MockLlm: queue exhausted — the agent loop ran more rounds than scripted");
    }
    return next;
  }
}

// Response builders for tests. The SDK's block types carry extra required
// fields in newer versions; mocks only need the structural subset the agent
// loop reads, so cast through unknown.
export function toolUseResponse(id: string, name: string, input: Record<string, unknown>): LlmResponse {
  return {
    stop_reason: "tool_use",
    content: [{ type: "tool_use", id, name, input } as unknown as Anthropic.ContentBlock],
    usage: { input_tokens: 100, output_tokens: 20 },
  };
}

export function textResponse(text: string): LlmResponse {
  return {
    stop_reason: "end_turn",
    content: [{ type: "text", text } as unknown as Anthropic.ContentBlock],
    usage: { input_tokens: 100, output_tokens: 20 },
  };
}
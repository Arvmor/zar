// The agent step (SPEC.md §3 step 6 — the only non-deterministic part of the
// request lifecycle). Everything around it is deterministic: routing, tokens,
// validation, tracing.
//
// MVP note: the tool loop runs client-side in the glue (self-hosted agent
// loop). This is the "abstract it in the glue" posture from SPEC.md §13 —
// swapping to the provider's server-side MCP connector later is a change here
// only, and requires the MCP servers to be publicly reachable (deferred).
import Anthropic from "@anthropic-ai/sdk";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import type { RouteDef } from "../manifest.ts";
import { validateAgentOutput } from "../validate.ts";
import { classifyLlmError, type LlmClient, type FailureKind } from "./llm.ts";

export interface ToolCallRecord {
  server: string;
  tool: string;
  ok: boolean;
  ms: number;
  error?: string;
}

export interface AgentRunResult {
  kind: "ok" | FailureKind;
  status?: number;
  body?: unknown;
  detail?: string;
  toolCalls: ToolCallRecord[];
  usage: { input: number; cacheWrite: number; cacheRead: number; output: number };
  rounds: number;
  finalText: string | null;
}

export interface RunRouteOpts {
  route: RouteDef;
  envelope: Record<string, unknown>;
  logicMd: string; // the whole LOGIC.md, as the cached system prefix
  llm: LlmClient;
  model: string;
  mcpUrls: Record<string, string>; // server name -> URL
  tokens: Record<string, string>; // server name -> per-request bearer token
  maxToolRounds: number;
  timeoutMs: number;
  maxOutputTokens: number;
}

async function connectMcp(url: string, token: string): Promise<Client> {
  const client = new Client({ name: "zar-glue", version: "0.1.0" });
  const transport = new StreamableHTTPClientTransport(new URL(url), {
    requestInit: {
      headers: {
        authorization: `Bearer ${token}`,
        accept: "application/json, text/event-stream",
      },
    },
  });
  await client.connect(transport);
  return client;
}

export async function runRoute(opts: RunRouteOpts): Promise<AgentRunResult> {
  const toolCalls: ToolCallRecord[] = [];
  const usage = { input: 0, cacheWrite: 0, cacheRead: 0, output: 0 };
  const clients = new Map<string, Client>();
  let rounds = 0;
  let lastResponse: { content: Anthropic.ContentBlock[]; stop_reason: string | null } | null = null;

  try {
    // 1. Connect to the route's MCP servers and collect the tool allowlist.
    //    Layer 1 (this filter) + layer 2 (token scopes, enforced MCP-side).
    const tools: Anthropic.Tool[] = [];
    const toolServer = new Map<string, string>();
    for (const [serverName, allowed] of Object.entries(opts.route.toolsets)) {
      const url = opts.mcpUrls[serverName];
      const token = opts.tokens[serverName];
      if (!url || !token) {
        return fail("config_error", `no URL/token for MCP server ${serverName}`, toolCalls, usage, rounds, null);
      }
      const client = await connectMcp(url, token);
      clients.set(serverName, client);
      const listed = await client.listTools();
      const allowedSet = new Set(allowed);
      for (const t of listed.tools) {
        if (!allowedSet.has(t.name)) continue;
        if (toolServer.has(t.name)) {
          return fail("config_error", `tool name ${t.name} collides across servers`, toolCalls, usage, rounds, null);
        }
        toolServer.set(t.name, serverName);
        tools.push({
          name: t.name,
          description: t.description ?? "",
          input_schema: t.inputSchema as Anthropic.Tool["input_schema"],
        });
      }
      for (const a of allowed) {
        if (!toolServer.has(a)) {
          return fail("config_error", `route allows tool ${a} but server ${serverName} does not expose it`, toolCalls, usage, rounds, null);
        }
      }
    }
    // Stable order keeps the cache prefix byte-identical across requests (SPEC.md §10).
    tools.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

    // 2. The agent loop. System = LOGIC.md (cacheable prefix); the envelope is
    //    a JSON *value* in the user message, never spliced into prompt text
    //    (SPEC.md §5.1).
    const system: Anthropic.TextBlockParam[] = [
      { type: "text", text: opts.logicMd, cache_control: { type: "ephemeral" } },
    ];
    const messages: Anthropic.MessageParam[] = [{ role: "user", content: JSON.stringify(opts.envelope) }];

    for (;;) {
      let resp;
      try {
        resp = await opts.llm.create(
          { model: opts.model, max_tokens: opts.maxOutputTokens, system, messages, tools },
          // Never auto-retry write routes (SPEC.md §8.3); read routes may retry once.
          { timeoutMs: opts.timeoutMs, maxRetries: opts.route.idempotent ? 0 : 1 },
        );
      } catch (err) {
        const c = classifyLlmError(err);
        return fail(c.kind, c.detail, toolCalls, usage, rounds, null, c.retryAfterSec);
      }
      usage.input += resp.usage.input_tokens ?? 0;
      usage.cacheWrite += resp.usage.cache_creation_input_tokens ?? 0;
      usage.cacheRead += resp.usage.cache_read_input_tokens ?? 0;
      usage.output += resp.usage.output_tokens ?? 0;
      lastResponse = resp;

      const toolUses = resp.content.filter(
        (b): b is Anthropic.ToolUseBlock => b.type === "tool_use",
      );
      messages.push({ role: "assistant", content: resp.content });

      if (resp.stop_reason === "max_tokens") {
        // A tool input cut off mid-generation can parse as a valid partial
        // object; never run tools on truncated input.
        return fail("invalid_output", "response truncated at max_tokens", toolCalls, usage, rounds, null);
      }
      if (resp.stop_reason === "refusal") {
        return fail("invalid_output", "model refused", toolCalls, usage, rounds, null);
      }
      if (toolUses.length === 0) break; // end_turn or another terminal stop

      rounds++;
      if (rounds > opts.maxToolRounds) {
        return fail("rounds_exceeded", `tool rounds exceeded cap of ${opts.maxToolRounds}`, toolCalls, usage, rounds, null);
      }

      // Execute all tool calls for this turn, preserving order, and return all
      // tool_results in a single user message.
      const toolResults: Anthropic.ToolResultBlockParam[] = await Promise.all(
        toolUses.map(async (tu): Promise<Anthropic.ToolResultBlockParam> => {
          const serverName = toolServer.get(tu.name)!;
          const client = clients.get(serverName)!;
          const t0 = Date.now();
          try {
            const res = await client.callTool({ name: tu.name, arguments: tu.input as Record<string, unknown> });
            const isError = Boolean((res as { isError?: boolean }).isError);
            const text = ((res as { content?: Array<{ type: string; text?: string }> }).content ?? [])
              .filter((c) => c.type === "text")
              .map((c) => c.text ?? "")
              .join("\n");
            toolCalls.push({ server: serverName, tool: tu.name, ok: !isError, ms: Date.now() - t0 });
            return {
              type: "tool_result",
              tool_use_id: tu.id,
              content: text || "(empty result)",
              ...(isError ? { is_error: true } : {}),
            };
          } catch (err) {
            toolCalls.push({ server: serverName, tool: tu.name, ok: false, ms: Date.now() - t0, error: String((err as Error)?.message ?? err) });
            return {
              type: "tool_result",
              tool_use_id: tu.id,
              content: JSON.stringify({ error: "tool_transport_error", message: String((err as Error)?.message ?? err) }),
              is_error: true,
            };
          }
        }),
      );
      messages.push({ role: "user", content: toolResults });
    }

    // 3. Deterministic post-processing: final text block -> JSON -> validate.
    if (!lastResponse) {
      return fail("invalid_output", "no response from model", toolCalls, usage, rounds, null);
    }
    const textBlocks = lastResponse.content.filter(
      (b): b is Anthropic.TextBlock => b.type === "text",
    );
    if (textBlocks.length === 0) {
      return fail("invalid_output", "final message has no text block", toolCalls, usage, rounds, null);
    }
    const finalText = textBlocks[textBlocks.length - 1]!.text; // not content[0] — SPEC.md §3
    let parsed: unknown;
    try {
      parsed = JSON.parse(finalText);
    } catch {
      return fail("invalid_output", "final text block is not JSON", toolCalls, usage, rounds, finalText);
    }
    const status =
      typeof parsed === "object" && parsed !== null && typeof (parsed as Record<string, unknown>)["status"] === "number"
        ? ((parsed as Record<string, unknown>)["status"] as number)
        : undefined;
    const v = validateAgentOutput(parsed, opts.route.statuses, status !== undefined ? opts.route.schemas[status] : undefined);
    if (!v.ok) {
      return fail("invalid_output", v.reason, toolCalls, usage, rounds, finalText);
    }
    return {
      kind: "ok",
      status: v.status,
      body: v.body,
      toolCalls,
      usage,
      rounds,
      finalText,
    };
  } finally {
    for (const client of clients.values()) {
      await client.close().catch(() => {});
    }
  }

  function fail(
    kind: FailureKind,
    detail: string,
    _toolCalls: ToolCallRecord[],
    _usage: typeof usage,
    _rounds: number,
    finalText: string | null,
    retryAfterSec?: number,
  ): AgentRunResult {
    return { kind, detail: retryAfterSec !== undefined ? `${detail} (retry_after=${retryAfterSec}s)` : detail, toolCalls, usage, rounds, finalText };
  }
}

export type { FailureKind };
// MCP server harness: express + the SDK's bearer-auth middleware + a stateless
// Streamable HTTP transport. Per-request tokens (SPEC.md §6.3) are verified
// here, at the edge of each MCP server, before any tool code runs. Layer 2 of
// the two default-deny layers in SPEC.md §6.2 — the glue's allowlist is layer 1.
//
// Stateless mode requires a fresh transport per HTTP request (the SDK throws on
// reuse). For airtight request isolation we build a fresh McpServer + transport
// per POST; tool registration is just function calls, so this is cheap.
import express from "express";
import http from "node:http";
import crypto from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/streamableHttp.js";
import { requireBearerAuth } from "@modelcontextprotocol/sdk/server/auth/middleware/bearerAuth.js";
import type { AuthInfo } from "@modelcontextprotocol/sdk/server/auth/types.js";
import { z } from "zod";
import { verifyToken, type McpTokenClaims } from "../tokens.ts";
import { ToolError, read_tool, write_tool, type ToolCtx } from "./tools.ts";

export interface McpServerOpts {
  name: string; // "db-read" | "db-write" — must match the token `aud` claim
  port: number;
  publicKey: crypto.KeyObject;
  db: DatabaseSync;
  audit: (entry: Record<string, unknown>) => void;
  maxBodyBytes?: number;
}

export interface RunningMcpServer {
  name: string;
  port: number;
  url: string;
  close: () => Promise<void>;
}

type ToolImpl = (ctx: ToolCtx, args: Record<string, unknown>) => Record<string, unknown>;

function claimsFromAuth(auth: AuthInfo | undefined): McpTokenClaims | null {
  if (!auth) return null;
  const extra = (auth.extra ?? {}) as Record<string, unknown>;
  return {
    sub: auth.clientId,
    aud: "",
    route: String(extra["route"] ?? ""),
    scopes: auth.scopes,
    req_id: String(extra["req_id"] ?? ""),
    idem: extra["idem"] === undefined || extra["idem"] === null ? null : String(extra["idem"]),
    iat: 0,
    exp: auth.expiresAt ?? 0,
  };
}

function buildMcpServer(opts: McpServerOpts): McpServer {
  const server = new McpServer({ name: opts.name, version: "0.1.0" });

  // Register a tool with the scope check (layer 2) built in. Scopes are
  // "serverName:toolName"; a token for another route's toolset is rejected.
  const registerTool = (
    name: string,
    description: string,
    inputShape: Record<string, z.ZodTypeAny>,
    impl: ToolImpl,
  ) => {
    const scope = `${opts.name}:${name}`;
    server.registerTool(
      name,
      { description, inputSchema: inputShape },
      async (args: Record<string, unknown>, extra) => {
        const claims = claimsFromAuth(extra.authInfo);
        const t0 = Date.now();
        const base = {
          ts: new Date().toISOString(),
          server: opts.name,
          tool: name,
          sub: claims?.sub ?? null,
          route: claims?.route ?? null,
          req_id: claims?.req_id ?? null,
          idem: claims?.idem ?? null,
          args,
        };
        if (!claims || !claims.scopes.includes(scope)) {
          opts.audit({ ...base, outcome: "forbidden" });
          return {
            content: [{ type: "text" as const, text: JSON.stringify({ error: "forbidden", scope }) }],
            isError: true,
          };
        }
        const ctx: ToolCtx = { db: opts.db, claims };
        try {
          const result = impl(ctx, args as never);
          opts.audit({ ...base, outcome: "ok", ms: Date.now() - t0 });
          return { content: [{ type: "text" as const, text: JSON.stringify(result) }] };
        } catch (err) {
          const code = err instanceof ToolError ? err.code : "internal_error";
          opts.audit({ ...base, outcome: code, ms: Date.now() - t0, error: String((err as Error)?.message ?? err) });
          return {
            content: [{ type: "text" as const, text: JSON.stringify({ error: code, message: String((err as Error)?.message ?? err) }) }],
            isError: true,
          };
        }
      },
    );
  };

  // Scalar-only map values for the generic tools (no nested objects/arrays).
  const scalarMap = z.record(z.union([z.string(), z.number(), z.boolean()]));

  if (opts.name === "db-read") {
    registerTool("read_tool", "Generic read over any table: equality filters and substring (contains) filters. Public/generic data access — no row scoping.", { table: z.string().max(40), filters: scalarMap.optional(), contains: z.record(z.string().max(200)).optional(), limit: z.number().int().min(1).max(100).optional() }, read_tool as ToolImpl);
  } else if (opts.name === "db-write") {
    registerTool("write_tool", "Generic write (insert/update) over any table. Requires an Idempotency-Key (writes dedupe on it); inserts auto-generate id/created_at. No row scoping.", { table: z.string().max(40), op: z.enum(["insert", "update"]), record: scalarMap.optional(), set: scalarMap.optional(), id: z.string().max(200).optional() }, write_tool as ToolImpl);
  } else {
    throw new Error(`unknown MCP server name: ${opts.name}`);
  }

  return server;
}

export async function createMcpApp(opts: McpServerOpts): Promise<express.Express> {
  const app = express();

  const verifier = {
    verifyAccessToken: async (token: string): Promise<AuthInfo> => {
      const claims = verifyToken(opts.publicKey, token);
      if (claims.aud !== opts.name) {
        throw Object.assign(new Error("token audience mismatch"), { status: 401, code: "invalid_token" });
      }
      return {
        token,
        clientId: claims.sub,
        scopes: claims.scopes,
        expiresAt: claims.exp,
        extra: { sub: claims.sub, route: claims.route, idem: claims.idem, req_id: claims.req_id },
      } satisfies AuthInfo;
    },
  };

  const jsonLimit = `${opts.maxBodyBytes ?? 64 * 1024}`;
  app.use(express.json({ limit: jsonLimit }));

  app.post("/mcp", requireBearerAuth({ verifier }), async (req, res) => {
    const server = buildMcpServer(opts);
    const transport = new StreamableHTTPServerTransport({ sessionIdGenerator: undefined }); // stateless
    await server.connect(transport);
    try {
      await transport.handleRequest(req as never, res as never, (req as never as { body: unknown }).body);
    } catch (err) {
      console.error(`[mcp:${opts.name}] handleRequest failed:`, err);
      if (!res.headersSent) {
        res.status(500).json({ error: "transport_error", message: String((err as Error)?.message ?? err) });
      } else {
        res.end();
      }
    } finally {
      await server.close().catch(() => {});
    }
  });

  app.get("/mcp", (_req, res) => {
    res.status(405).json({ error: "method_not_allowed" });
  });
  app.delete("/mcp", (_req, res) => {
    res.status(405).json({ error: "method_not_allowed" });
  });

  return app;
}

export async function startMcpServer(opts: McpServerOpts): Promise<RunningMcpServer> {
  const app = await createMcpApp(opts);
  const httpServer = app.listen(opts.port, "127.0.0.1");
  await onceListening(httpServer);
  const port = (httpServer.address() as { port: number }).port;
  return {
    name: opts.name,
    port,
    url: `http://127.0.0.1:${port}/mcp`,
    close: () =>
      new Promise<void>((resolve, reject) => {
        httpServer.close((err) => (err ? reject(err) : resolve()));
      }),
  };
}

function onceListening(server: http.Server): Promise<void> {
  return new Promise((resolve) => {
    if (server.listening) return resolve();
    server.once("listening", () => resolve());
  });
}
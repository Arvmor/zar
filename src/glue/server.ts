// The glue: deterministic edge (SPEC.md §3 steps 1-5, 8-9). Plain node:http —
// auth, body cap, rate limit, route manifest, per-request MCP tokens, envelope,
// agent run, output validation, trace. The agent controls only the LLM step.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import crypto from "node:crypto";
import type { DatabaseSync } from "node:sqlite";
import {
  GLUE_PORT,
  DB_READ_PORT,
  DB_WRITE_PORT,
  DB_PATH,
  USERS_PATH,
  LOGIC_PATH,
  DATA_DIR,
  TRACES_DIR,
  MODEL,
  MAX_TOOL_ROUNDS,
  MAX_BODY_BYTES,
  LLM_TIMEOUT_MS,
  TOKEN_TTL_SECONDS,
  RATE_LIMIT_PER_SEC,
  RATE_LIMIT_BURST,
} from "../config.ts";
import { openDb } from "../db.ts";
import { loadManifest, matchRoute, type RouteDef } from "../manifest.ts";
import { generateSigningKey, signToken } from "../tokens.ts";
import { startMcpServer, type RunningMcpServer } from "../mcp/server.ts";
import { defaultLlm, type LlmClient } from "./llm.ts";
import { runRoute } from "./agent.ts";

export interface StackConfig {
  gluePort?: number;
  dbReadPort?: number;
  dbWritePort?: number;
  dataDir?: string;
  tracesDir?: string;
  dbPath?: string;
  usersPath?: string;
  logicPath?: string;
  llm?: LlmClient;
  model?: string;
  maxBodyBytes?: number;
}

export interface Stack {
  glueUrl: string;
  dbReadUrl: string;
  dbWriteUrl: string;
  dbRead: DatabaseSync;
  dbWrite: DatabaseSync;
  routes: RouteDef[];
  publicKey: import("node:crypto").KeyObject;
  privateKey: import("node:crypto").KeyObject;
  close: () => Promise<void>;
}

interface RateBucket {
  tokens: number;
  updatedAt: number;
}

function appendJsonl(file: string, entry: Record<string, unknown>): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.appendFileSync(file, JSON.stringify(entry) + "\n");
}

function loadUsers(usersPath: string): Map<string, string> {
  if (!fs.existsSync(usersPath)) {
    throw new Error(`users file not found: ${usersPath} — run "npm run seed" first`);
  }
  const raw = JSON.parse(fs.readFileSync(usersPath, "utf8")) as Record<string, string>;
  return new Map(Object.entries(raw)); // api key -> user_id
}

export async function startStack(cfg: StackConfig = {}): Promise<Stack> {
  const dataDir = cfg.dataDir ?? DATA_DIR;
  const tracesDir = cfg.tracesDir ?? TRACES_DIR;
  const dbPath = cfg.dbPath ?? path.join(dataDir, "orders.db");
  const usersPath = cfg.usersPath ?? path.join(dataDir, "users.json");
  const logicPath = cfg.logicPath ?? LOGIC_PATH;
  const maxBodyBytes = cfg.maxBodyBytes ?? MAX_BODY_BYTES;

  fs.mkdirSync(dataDir, { recursive: true });
  fs.mkdirSync(tracesDir, { recursive: true });

  const signingKey = generateSigningKey();
  const users = loadUsers(usersPath);
  const routes = loadManifest(logicPath);
  const logicMd = fs.readFileSync(logicPath, "utf8");
  const llm: LlmClient = cfg.llm ?? defaultLlm();

  // Two DB roles (SPEC.md §7.3): the read server's connection is read-only,
  // so it structurally cannot write even if every other control fails.
  const dbWrite = openDb(dbPath);
  const dbRead = openDb(dbPath, { readOnly: true });

  const mcpAuditFile = path.join(tracesDir, "mcp-audit.jsonl");
  const traceFile = path.join(tracesDir, "glue-traces.jsonl");
  const audit = (entry: Record<string, unknown>) => appendJsonl(mcpAuditFile, entry);

  const mcpRead = await startMcpServer({ name: "db-read", port: cfg.dbReadPort ?? DB_READ_PORT, publicKey: signingKey.publicKey, db: dbRead, audit });
  const mcpWrite = await startMcpServer({ name: "db-write", port: cfg.dbWritePort ?? DB_WRITE_PORT, publicKey: signingKey.publicKey, db: dbWrite, audit });
  const mcpUrls: Record<string, string> = { "db-read": mcpRead.url, "db-write": mcpWrite.url };

  const buckets = new Map<string, RateBucket>();
  const rateOk = (userId: string): boolean => {
    const now = Date.now();
    let b = buckets.get(userId);
    if (!b) {
      b = { tokens: RATE_LIMIT_BURST, updatedAt: now };
      buckets.set(userId, b);
    }
    b.tokens = Math.min(RATE_LIMIT_BURST, b.tokens + ((now - b.updatedAt) / 1000) * RATE_LIMIT_PER_SEC);
    b.updatedAt = now;
    if (b.tokens < 1) return false;
    b.tokens -= 1;
    return true;
  };

  const sendJson = (res: http.ServerResponse, status: number, body: unknown, headers: Record<string, string> = {}) => {
    const payload = JSON.stringify(body);
    res.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(payload), ...headers });
    res.end(payload);
  };

  const readBody = (req: http.IncomingMessage): Promise<{ ok: true; raw: string } | { ok: false; status: number; error: string }> =>
    new Promise((resolve) => {
      let size = 0;
      const chunks: Buffer[] = [];
      req.on("data", (chunk: Buffer) => {
        size += chunk.length;
        if (size > maxBodyBytes) {
          resolve({ ok: false, status: 413, error: "body_too_large" });
          req.destroy();
          return;
        }
        chunks.push(chunk);
      });
      req.on("end", () => resolve({ ok: true, raw: Buffer.concat(chunks).toString("utf8") }));
      req.on("error", () => resolve({ ok: false, status: 400, error: "bad_request" }));
    });

  const handler = async (req: http.IncomingMessage, res: http.ServerResponse) => {
    const requestId = `req_${crypto.randomUUID().slice(0, 8)}`;
    const t0 = Date.now();
    const traceBase: Record<string, unknown> = { request_id: requestId, ts: new Date().toISOString() };
    try {
      const url = new URL(req.url ?? "/", "http://localhost");

      // Step 1: body-size cap (SPEC.md §3). Check the declared length first so
      // the client gets a clean 413 instead of a reset socket.
      const declaredLen = req.headers["content-length"];
      if (declaredLen !== undefined && Number(declaredLen) > maxBodyBytes) {
        sendJson(res, 413, { error: "body_too_large", request_id: requestId });
        return;
      }
      const bodyRes = await readBody(req);
      if (!bodyRes.ok) {
        sendJson(res, bodyRes.status, { error: bodyRes.error, request_id: requestId });
        return;
      }

      // Step 2: auth subrequest equivalent — user_id comes from the auth layer,
      // never from the body (SPEC.md §5.1)
      const authHeader = String(req.headers["authorization"] ?? "");
      const apiKey = authHeader.startsWith("Bearer ") ? authHeader.slice(7) : "";
      const userId = users.get(apiKey);
      if (!userId) {
        traceBase["outcome"] = "401";
        sendJson(res, 401, { error: "unauthorized", request_id: requestId });
        return;
      }

      // Step 1: per-user rate limit
      if (!rateOk(userId)) {
        sendJson(res, 429, { error: "rate_limited", request_id: requestId }, { "retry-after": "1" });
        return;
      }

      // Step 3: route manifest match — deterministic routing, 404 if no match
      const match = matchRoute(routes, req.method ?? "GET", url.pathname);
      if (!match) {
        traceBase["outcome"] = "404";
        sendJson(res, 404, { error: "not_found", request_id: requestId });
        return;
      }
      const { route, params } = match;
      traceBase["route_id"] = route.id;
      traceBase["user_id"] = userId;

      // Write routes require an Idempotency-Key (SPEC.md §8.3)
      const idemHeader = req.headers["idempotency-key"];
      const idem = typeof idemHeader === "string" && idemHeader !== "" ? idemHeader : null;
      if (route.idempotent && !idem) {
        sendJson(res, 400, { error: "idempotency_key_required", request_id: requestId });
        return;
      }

      // Step 5: envelope. The body is always a JSON *value* inside the envelope,
      // never spliced into prompt text.
      let bodyValue: unknown;
      if (bodyRes.raw.trim() === "") {
        bodyValue = null;
      } else {
        try {
          bodyValue = JSON.parse(bodyRes.raw);
        } catch {
          bodyValue = undefined; // signal: non-JSON body
        }
      }
      const envelope: Record<string, unknown> = {
        request_id: requestId,
        route_id: route.id,
        method: req.method,
        path: url.pathname,
        path_params: params,
        query: Object.fromEntries(url.searchParams),
        user_id: userId,
        received_at: new Date().toISOString(),
      };
      if (bodyValue === undefined) {
        envelope["body_raw"] = bodyRes.raw.slice(0, maxBodyBytes);
      } else {
        envelope["body"] = bodyValue;
      }

      // Step 4: mint short-lived MCP tokens bound to user, route, scopes
      const tokens: Record<string, string> = {};
      for (const [serverName, allowedTools] of Object.entries(route.toolsets)) {
        tokens[serverName] = signToken(
          signingKey.privateKey,
          {
            sub: userId,
            aud: serverName,
            route: route.id,
            scopes: allowedTools.map((t) => `${serverName}:${t}`),
            req_id: requestId,
            idem,
          },
          TOKEN_TTL_SECONDS,
        );
      }

      // Step 6: the agent (the only non-deterministic step)
      const result = await runRoute({
        route,
        envelope,
        logicMd,
        llm,
        model: cfg.model ?? MODEL,
        mcpUrls,
        tokens,
        maxToolRounds: MAX_TOOL_ROUNDS,
        timeoutMs: LLM_TIMEOUT_MS,
        maxOutputTokens: 16000,
      });

      // Step 8-9: deterministic validation + response mapping (SPEC.md §5.3)
      const writeSucceeded = result.toolCalls.some((c) => c.ok) && Object.keys(route.toolsets).some((s) => s.includes("write"));
      let httpStatus: number;
      let responseBody: unknown;
      let outcome: string;
      switch (result.kind) {
        case "ok":
          httpStatus = result.status!;
          responseBody = result.body;
          outcome = String(httpStatus);
          break;
        case "timeout":
          httpStatus = 504;
          responseBody = { error: "agent_timeout", request_id: requestId };
          outcome = "504";
          break;
        case "provider_error":
          httpStatus = (result.detail ?? "").includes("retry_after") ? 503 : 502;
          responseBody = httpStatus === 503
            ? { error: "upstream_rate_limited", request_id: requestId }
            : { error: "upstream_error", request_id: requestId };
          outcome = String(httpStatus);
          break;
        case "rounds_exceeded":
          httpStatus = 502;
          responseBody = { error: "agent_rounds_exceeded", request_id: requestId };
          outcome = "502";
          break;
        case "config_error":
          httpStatus = 500;
          responseBody = { error: "route_config_error", detail: result.detail, request_id: requestId };
          outcome = "500";
          break;
        case "invalid_output":
        default:
          httpStatus = 502;
          responseBody = { error: "agent_output_invalid", request_id: requestId };
          outcome = "502";
          break;
      }

      appendJsonl(traceFile, {
        ...traceBase,
        outcome,
        latency_ms: Date.now() - t0,
        model: cfg.model ?? MODEL,
        envelope,
        tool_calls: result.toolCalls,
        usage: result.usage,
        rounds: result.rounds,
        final_text: result.finalText,
        detail: result.detail ?? null,
        partial_side_effects: writeSucceeded && httpStatus >= 500,
      });

      const headers: Record<string, string> = {};
      if (httpStatus === 503) headers["retry-after"] = "5";
      sendJson(res, httpStatus, responseBody, headers);
    } catch (err) {
      appendJsonl(traceFile, { ...traceBase, outcome: "500_unhandled", error: String((err as Error)?.stack ?? err) });
      if (!res.headersSent) {
        sendJson(res, 500, { error: "internal_error", request_id: requestId });
      } else {
        res.end();
      }
    }
  };

  const httpServer = http.createServer((req, res) => {
    void handler(req, res);
  });
  await new Promise<void>((resolve) => httpServer.listen(cfg.gluePort ?? GLUE_PORT, "127.0.0.1", resolve));
  const gluePort = (httpServer.address() as { port: number }).port;

  const close = async () => {
    await new Promise<void>((resolve) => httpServer.close(() => resolve()));
    await mcpRead.close();
    await mcpWrite.close();
    dbRead.close();
    dbWrite.close();
  };

  return {
    glueUrl: `http://127.0.0.1:${gluePort}`,
    dbReadUrl: mcpRead.url,
    dbWriteUrl: mcpWrite.url,
    dbRead,
    dbWrite,
    routes,
    publicKey: signingKey.publicKey,
    privateKey: signingKey.privateKey,
    close,
  };
}

// CLI entry: `npm start`
const entryPoint = process.argv[1];
if (entryPoint && import.meta.url === pathToFileURL(path.resolve(entryPoint)).href) {
  startStack().then((stack) => {
    console.log(`glue listening on ${stack.glueUrl}`);
    console.log(`routes: ${stack.routes.map((r) => `${r.method} ${r.pathTemplate}`).join(", ")}`);
    console.log(`model: ${MODEL}`);
  });
}
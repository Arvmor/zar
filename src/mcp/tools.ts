// MCP tool implementations. Prototype decision 2026-12-06: the tools are
// generic, schema-agnostic data access — like a public SQLite MCP. Any table
// is addressable; there is no tenancy, no per-table business rules, no caps.
// Token claims are used only for audit logging and idempotency keys.
//
// What is still enforced in code (generic plumbing, not business logic):
//   - table/column names are validated against `pragma table_info`, and every
//     value is bound as a parameter — there is no raw-SQL path.
//   - writes require an Idempotency-Key and dedupe on
//     (sub, route, idem, op); a replayed write returns the stored response.
//   - inserts auto-generate a UUID `id` (and stamp `created_at`) when the
//     table has those columns and the record omits them — the agent never
//     invents IDs.
//   - the db-read MCP server's SQLite connection is read-only (structural).
//
// What is NOT enforced anymore (advisory prose in LOGIC.md only):
// row scoping/tenancy, state machines, per-user caps, field validation.
import crypto from "node:crypto";
import type { DatabaseSync, SQLInputValue } from "node:sqlite";
import type { McpTokenClaims } from "../tokens.ts";

export class ToolError extends Error {
  code: string;
  constructor(code: string, message: string) {
    super(message);
    this.name = "ToolError";
    this.code = code;
  }
}

export interface ToolCtx {
  db: DatabaseSync;
  claims: McpTokenClaims;
}

export type ToolResult = Record<string, unknown>;

const nowIso = () => new Date().toISOString();

/** Validate a table name and return its columns. Empty => unknown table. */
function tableColumns(db: DatabaseSync, table: string): string[] {
  if (!/^\w+$/.test(table)) throw new ToolError("bad_request", `invalid table name: ${table || "(none)"}`);
  // table is name-validated above, so interpolation is safe.
  const rows = db.prepare(`PRAGMA table_info("${table}")`).all() as Array<Record<string, unknown>>;
  const cols = rows.map((r) => String(r["name"]));
  if (cols.length === 0) throw new ToolError("bad_request", `unknown table: ${table}`);
  return cols;
}

function assertScalar(v: unknown): v is string | number | boolean {
  return typeof v === "string" || typeof v === "number" || typeof v === "boolean";
}

/** Generic read over any table: equality + substring filters. No row scoping. */
export function read_tool(ctx: ToolCtx, args: { table?: unknown; filters?: unknown; contains?: unknown; limit?: unknown }): ToolResult {
  const table = String(args.table ?? "");
  const cols = tableColumns(ctx.db, table);

  const where: string[] = [];
  const params: Array<string | number | boolean> = [];

  const filters = (args.filters ?? {}) as Record<string, unknown>;
  for (const [key, value] of Object.entries(filters)) {
    if (!cols.includes(key)) throw new ToolError("bad_request", `unknown column: ${key}`);
    if (!assertScalar(value)) throw new ToolError("bad_request", `filter ${key} must be a scalar`);
    where.push(`"${key}" = ?`);
    params.push(value as string | number);
  }

  // Substring (LIKE) filters, escaped so user text can't inject wildcards.
  const contains = (args.contains ?? {}) as Record<string, unknown>;
  for (const [key, value] of Object.entries(contains)) {
    if (!cols.includes(key)) throw new ToolError("bad_request", `unknown column: ${key}`);
    if (typeof value !== "string") throw new ToolError("bad_request", `contains ${key} must be a string`);
    if (value.length > 200) throw new ToolError("bad_request", `contains ${key} too long (max 200 chars)`);
    where.push(`"${key}" LIKE ? ESCAPE '\\'`);
    params.push(`%${value.replace(/[\\%_]/g, (c) => "\\" + c)}%`);
  }

  const rawLimit = args.limit === undefined || args.limit === null ? 20 : Number(args.limit);
  const limit = Math.max(1, Math.min(100, Math.floor(rawLimit) || 20));

  const sql = `SELECT * FROM "${table}"${where.length > 0 ? ` WHERE ${where.join(" AND ")}` : ""} LIMIT ?`;
  const rows = ctx.db.prepare(sql).all(...params.map((p) => p as SQLInputValue), limit) as Array<Record<string, unknown>>;
  return { count: rows.length, rows };
}

/** Generic write (insert/update) over any table. Idempotency-Key required. */
export function write_tool(ctx: ToolCtx, args: { table?: unknown; op?: unknown; record?: unknown; set?: unknown; id?: unknown }): ToolResult {
  const table = String(args.table ?? "");
  const cols = tableColumns(ctx.db, table);
  const op = String(args.op ?? "");
  if (op !== "insert" && op !== "update") throw new ToolError("bad_request", "op must be 'insert' or 'update'");
  const idem = ctx.claims.idem;
  if (!idem) {
    // Glue rejects a missing Idempotency-Key with 400 before the agent runs;
    // this is the second layer (defense in depth).
    throw new ToolError("forbidden", "write route requires an Idempotency-Key");
  }

  const dedupeKey = `${ctx.claims.sub}|${ctx.claims.route}|${idem}|write_tool:${op}`;
  const existing = ctx.db.prepare("SELECT response FROM idempotency_keys WHERE k = ?").get(dedupeKey);
  if (existing) return JSON.parse((existing as Record<string, unknown>)["response"] as string);

  if (op === "insert") return insertRow(ctx, table, cols, args.record, dedupeKey);
  return updateRow(ctx, table, cols, args, dedupeKey);
}

function insertRow(ctx: ToolCtx, table: string, cols: string[], record: unknown, dedupeKey: string): ToolResult {
  const rec = (record ?? {}) as Record<string, unknown>;

  const columns: string[] = [];
  const values: Array<string | number> = [];
  const push = (name: string, value: string | number) => {
    columns.push(name);
    values.push(value);
  };
  for (const [key, value] of Object.entries(rec)) {
    if (!cols.includes(key)) throw new ToolError("bad_request", `unknown column: ${key}`);
    if (key === "id" || key === "created_at") continue; // handled below
    if (!assertScalar(value)) throw new ToolError("bad_request", `column ${key} must be a scalar`);
    push(key, value as string | number);
  }
  // Generic conventions, not table-specific rules:
  if (cols.includes("id") && rec["id"] === undefined) push("id", crypto.randomUUID());
  if (cols.includes("created_at") && rec["created_at"] === undefined) push("created_at", nowIso());
  if (columns.length === 0) throw new ToolError("bad_request", "record is empty");

  ctx.db.exec("BEGIN IMMEDIATE");
  try {
    const sql = `INSERT INTO "${table}" (${columns.map((c) => `"${c}"`).join(", ")}) VALUES (${columns.map(() => "?").join(", ")})`;
    try {
      ctx.db.prepare(sql).run(...values);
    } catch (err) {
      // Schema constraints (NOT NULL, UNIQUE, FK) are the validators now.
      throw new ToolError("conflict", `insert failed: ${String((err as Error)?.message ?? err)}`);
    }
    const result = { table, op: "insert", row: Object.fromEntries(columns.map((c, i) => [c, values[i]])) };
    ctx.db
      .prepare("INSERT INTO idempotency_keys (k, response, created_at) VALUES (?, ?, ?)")
      .run(dedupeKey, JSON.stringify(result), nowIso());
    ctx.db.exec("COMMIT");
    return result;
  } catch (err) {
    ctx.db.exec("ROLLBACK");
    throw err;
  }
}

function updateRow(ctx: ToolCtx, table: string, cols: string[], args: { set?: unknown; id?: unknown }, dedupeKey: string): ToolResult {
  const targetId = args.id === undefined || args.id === null ? "" : String(args.id);
  if (!targetId || targetId.length > 200) throw new ToolError("bad_request", "id is required to target a row");
  if (!cols.includes("id")) throw new ToolError("bad_request", "table has no id column");
  const set = (args.set ?? {}) as Record<string, unknown>;

  const assignments: Array<[string, string | number]> = [];
  for (const [key, value] of Object.entries(set)) {
    if (!cols.includes(key)) throw new ToolError("bad_request", `unknown column: ${key}`);
    if (!assertScalar(value)) throw new ToolError("bad_request", `column ${key} must be a scalar`);
    assignments.push([key, value as string | number]);
  }
  if (assignments.length === 0) throw new ToolError("bad_request", "set is empty");

  ctx.db.exec("BEGIN IMMEDIATE");
  try {
    const setSql = assignments.map(([c]) => `"${c}" = ?`).join(", ");
    // No row scoping: the tools are public/generic by design. Whether an agent
    // only touches its own user's rows is a LOGIC.md prose rule (advisory).
    const res = ctx.db
      .prepare(`UPDATE "${table}" SET ${setSql} WHERE id = ?`)
      .run(...assignments.map(([, v]) => v), targetId) as { changes?: number | bigint };
    if (Number(res["changes"] ?? 0) === 0) throw new ToolError("not_found", "row not found");
    const result = { table, op: "update", id: targetId, updated: assignments.map(([c]) => c) };
    ctx.db
      .prepare("INSERT INTO idempotency_keys (k, response, created_at) VALUES (?, ?, ?)")
      .run(dedupeKey, JSON.stringify(result), nowIso());
    ctx.db.exec("COMMIT");
    return result;
  } catch (err) {
    ctx.db.exec("ROLLBACK");
    throw err;
  }
}
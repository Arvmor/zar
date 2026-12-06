// The actual tool implementations (SPEC.md §6.1: narrow, typed operations
// with server-side invariants — no generic tools). Identity and tenancy come
// from the token claims, never from tool arguments or the request body.
import type { DatabaseSync } from "node:sqlite";
import type { McpTokenClaims } from "../tokens.ts";
import { ORDER_STATUSES } from "../db.ts";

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

// ---------------------------------------------------------------------------
// db-read server tools
// ---------------------------------------------------------------------------

export function get_order(ctx: ToolCtx, args: { order_id: string }): ToolResult {
  const orderId = String(args.order_id ?? "");
  if (!orderId || orderId.length > 200) throw new ToolError("bad_request", "order_id required");
  const row = ctx.db
    .prepare("SELECT id, owner_id, status, item, amount_cents, created_at FROM orders WHERE id = ? AND owner_id = ?")
    .get(orderId, ctx.claims.sub);
  // Missing OR not owned -> same error. Never reveal that the order exists
  // (SPEC.md §4 worked example, rule 1).
  if (!row) throw new ToolError("not_found", "order not found");
  const r = row as Record<string, unknown>;
  return {
    order: {
      order_id: r["id"],
      owner_id: r["owner_id"],
      status: r["status"],
      item: r["item"],
      amount_cents: r["amount_cents"],
      created_at: r["created_at"],
    },
  };
}

export function search_orders(
  ctx: ToolCtx,
  args: { q?: string; status?: string; limit?: number },
): ToolResult {
  const q = args.q === undefined || args.q === null ? "" : String(args.q);
  if (q.length > 200) throw new ToolError("bad_request", "q too long (max 200 chars)");
  let statusFilter: string | null = null;
  if (args.status !== undefined && args.status !== null && String(args.status) !== "") {
    const s = String(args.status);
    if (!(ORDER_STATUSES as readonly string[]).includes(s)) {
      throw new ToolError("bad_request", `unknown status filter: ${s}`);
    }
    statusFilter = s;
  }
  const rawLimit = args.limit === undefined || args.limit === null ? 10 : Number(args.limit);
  const limit = Math.max(1, Math.min(20, Math.floor(rawLimit) || 10));

  const where = ["owner_id = ?"];
  const params: Array<string | number> = [ctx.claims.sub];
  if (q !== "") {
    where.push("item LIKE ? ESCAPE '\\'");
    params.push(`%${q.replace(/[\\%_]/g, (c) => "\\" + c)}%`);
  }
  if (statusFilter) {
    where.push("status = ?");
    params.push(statusFilter);
  }
  params.push(limit);
  const rows = ctx.db
    .prepare(
      `SELECT id, status, item, amount_cents, created_at FROM orders
       WHERE ${where.join(" AND ")}
       ORDER BY created_at DESC
       LIMIT ?`,
    )
    .all(...params);
  return {
    count: rows.length,
    orders: rows.map((r) => {
      const row = r as Record<string, unknown>;
      return {
        order_id: row["id"],
        status: row["status"],
        item: row["item"],
        amount_cents: row["amount_cents"],
        created_at: row["created_at"],
      };
    }),
  };
}

// ---------------------------------------------------------------------------
// db-write server tools
// ---------------------------------------------------------------------------

export function cancel_order(
  ctx: ToolCtx,
  args: { order_id: string; reason?: string },
): ToolResult {
  const orderId = String(args.order_id ?? "");
  if (!orderId || orderId.length > 200) throw new ToolError("bad_request", "order_id required");
  const reason = args.reason === undefined || args.reason === null ? "" : String(args.reason);
  if (reason.length > 500) throw new ToolError("bad_request", "reason too long (max 500 chars)");
  const idem = ctx.claims.idem;
  if (!idem) {
    // Glue rejects missing Idempotency-Key with 400 before the agent runs;
    // this is the second layer (defense in depth).
    throw new ToolError("forbidden", "write route requires an Idempotency-Key");
  }

  const dedupeKey = `${ctx.claims.sub}|${ctx.claims.route}|${idem}|cancel_order`;
  const existing = ctx.db.prepare("SELECT response FROM idempotency_keys WHERE k = ?").get(dedupeKey);
  if (existing) {
    return JSON.parse((existing as Record<string, unknown>)["response"] as string);
  }

  // Per-user daily write cap (SPEC.md §7.4): <= 5 cancellations/day.
  const dayStart = `${nowIso().slice(0, 10)}T00:00:00.000Z`;
  const cancelledToday = ctx.db
    .prepare("SELECT COUNT(*) AS n FROM orders WHERE owner_id = ? AND cancelled_at >= ?")
    .get(ctx.claims.sub, dayStart) as Record<string, unknown>;
  if (Number(cancelledToday["n"]) >= 5) {
    throw new ToolError("rate_limited", "max 5 cancellations per day");
  }

  const ownerEmail = ctx.db.prepare("SELECT email FROM users WHERE id = ?").get(ctx.claims.sub) as
    | Record<string, unknown>
    | undefined;

  ctx.db.exec("BEGIN IMMEDIATE");
  try {
    const row = ctx.db
      .prepare("SELECT id, owner_id, status, item, amount_cents, created_at FROM orders WHERE id = ? AND owner_id = ?")
      .get(orderId, ctx.claims.sub);
    if (!row) throw new ToolError("not_found", "order not found");
    const order = row as Record<string, unknown>;
    const status = String(order["status"]);
    if (status !== "pending" && status !== "paid_not_shipped") {
      throw new ToolError("not_cancellable", `order status is ${status}`);
    }
    const createdAt = String(order["created_at"]);
    const ageMs = Date.now() - Date.parse(createdAt);
    if (ageMs > 30 * 24 * 3600 * 1000) {
      throw new ToolError("too_old", "orders older than 30 days cannot be cancelled");
    }

    const ts = nowIso();
    ctx.db
      .prepare("UPDATE orders SET status = 'cancelled', cancelled_at = ? WHERE id = ? AND owner_id = ?")
      .run(ts, orderId, ctx.claims.sub);
    // Coarse command tool: the whole transactional unit happens server-side
    // in one DB transaction (SPEC.md §8.2) — status change, refund queue,
    // outbox email, idempotency record.
    ctx.db
      .prepare("INSERT INTO refund_queue (order_id, owner_id, amount_cents, created_at) VALUES (?, ?, ?, ?)")
      .run(orderId, ctx.claims.sub, Number(order["amount_cents"]), ts);
    ctx.db
      .prepare("INSERT INTO email_outbox (template, recipient, payload, created_at) VALUES (?, ?, ?, ?)")
      .run(
        "order_cancelled",
        ownerEmail ? String(ownerEmail["email"]) : "",
        JSON.stringify({ order_id: orderId, status: "cancelled" }),
        ts,
      );
    const result = { order_id: orderId, status: "cancelled", refund: "pending_review", email: "queued" };
    ctx.db
      .prepare("INSERT INTO idempotency_keys (k, response, created_at) VALUES (?, ?, ?)")
      .run(dedupeKey, JSON.stringify(result), ts);
    ctx.db.exec("COMMIT");
    return result;
  } catch (err) {
    ctx.db.exec("ROLLBACK");
    throw err;
  }
}
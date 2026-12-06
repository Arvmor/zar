// Validates the agent's final `{status, body}` against the route's
// response_schema (SPEC.md §5.2). MVP scope: top-level body keys are
// checked against declared fields; anything else is rejected (502 upstream).
import type { FieldSpec } from "./manifest.ts";

export function validateAgentOutput(
  parsed: unknown,
  allowedStatuses: number[],
  schemaForStatus: FieldSpec[] | undefined,
): { ok: true; status: number; body: unknown } | { ok: false; reason: string } {
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    return { ok: false, reason: "top-level output is not an object" };
  }
  const obj = parsed as Record<string, unknown>;
  const keys = Object.keys(obj);
  if (!keys.includes("status") || !keys.includes("body")) {
    return { ok: false, reason: "output must have exactly `status` and `body`" };
  }
  const extra = keys.filter((k) => k !== "status" && k !== "body");
  if (extra.length > 0) {
    return { ok: false, reason: `unexpected keys in output: ${extra.join(", ")}` };
  }
  const status = obj["status"];
  if (typeof status !== "number" || !Number.isInteger(status)) {
    return { ok: false, reason: "status must be an integer" };
  }
  if (!allowedStatuses.includes(status)) {
    return { ok: false, reason: `status ${status} not in allowed set [${allowedStatuses.join(", ")}]` };
  }
  const body = obj["body"];
  if (schemaForStatus) {
    const err = validateBody(body, schemaForStatus);
    if (err) return { ok: false, reason: err };
  } else if (typeof body !== "object" || body === null) {
    return { ok: false, reason: "body must be an object or array" };
  }
  return { ok: true, status, body };
}

function typeOk(value: unknown, type: FieldSpec["type"], literal: unknown): boolean {
  switch (type) {
    case "string":
      return typeof value === "string";
    case "integer":
      return typeof value === "number" && Number.isInteger(value);
    case "number":
      return typeof value === "number";
    case "boolean":
      return typeof value === "boolean";
    case "array":
      return Array.isArray(value);
    case "object":
      return typeof value === "object" && value !== null && !Array.isArray(value);
    case "literal":
      return value === literal;
  }
}

function validateBody(body: unknown, fields: FieldSpec[]): string | null {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return "body is not an object";
  }
  const obj = body as Record<string, unknown>;
  const bodyKeys = Object.keys(obj);
  const declared = new Set(fields.map((f) => f.name));
  for (const key of bodyKeys) {
    if (!declared.has(key)) return `body has undeclared key: ${key}`;
  }
  for (const field of fields) {
    const value = obj[field.name];
    if (value === undefined) return `body missing key: ${field.name}`;
    if (!typeOk(value, field.type, field.literal)) {
      return `body key ${field.name} has wrong type (expected ${field.type})`;
    }
  }
  return null;
}
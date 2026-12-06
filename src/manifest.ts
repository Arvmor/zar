// Builds the route manifest from LOGIC.md header blocks (SPEC.md §4).
// The glue never interprets prose; it only uses these parsed blocks for
// deterministic routing, tool allowlisting, status gating and body validation.
import fs from "node:fs";

export type FieldType = "string" | "integer" | "number" | "boolean" | "array" | "object" | "literal";

export interface FieldSpec {
  name: string;
  type: FieldType;
  literal?: unknown;
}

export interface RouteDef {
  id: string;
  method: string;
  pathTemplate: string; // e.g. /orders/{order_id}/cancel
  pattern: RegExp;
  paramNames: string[];
  toolsets: Record<string, string[]>; // mcp server name -> allowed tool names
  statuses: number[];
  idempotent: boolean;
  schemas: Record<number, FieldSpec[]>; // status -> allowed body shape
}

export interface Manifest {
  routes: RouteDef[];
}

function parseInlineList(s: string): string[] {
  const inner = s.trim().replace(/^\[|\]$/g, "");
  if (inner.trim() === "") return [];
  return inner.split(",").map((x) => x.trim());
}

function parseFlowMap(s: string): Record<string, string> {
  const inner = s.trim().replace(/^\{|\}$/g, "");
  const out: Record<string, string> = {};
  if (inner.trim() === "") return out;
  // split on top-level commas (our MVP schemas have no nested braces)
  let depth = 0;
  let inQuote = false;
  let cur = "";
  const parts: string[] = [];
  for (const ch of inner) {
    if (ch === '"') inQuote = !inQuote;
    if (!inQuote && ch === "{") depth++;
    if (!inQuote && ch === "}") depth--;
    if (ch === "," && depth === 0 && !inQuote) {
      parts.push(cur);
      cur = "";
      continue;
    }
    cur += ch;
  }
  if (cur.trim() !== "") parts.push(cur);
  for (const part of parts) {
    const idx = part.indexOf(":");
    if (idx === -1) continue;
    const key = part.slice(0, idx).trim().replace(/^"|"$/g, "");
    const val = part.slice(idx + 1).trim();
    out[key] = val;
  }
  return out;
}

function parseFieldType(val: string): FieldSpec {
  const v = val.trim();
  if (/^".*"$/.test(v)) return { name: "", type: "literal", literal: JSON.parse(v) };
  if (v === "string" || v === "integer" || v === "number" || v === "boolean" || v === "array" || v === "object") {
    return { name: "", type: v };
  }
  throw new Error(`unknown field type in response_schema: ${val}`);
}

function deriveRouteId(method: string, pathTemplate: string): string {
  const segs = pathTemplate.split("/").filter((s) => s !== "");
  return segs.map((s) => s.replace(/[{}]/g, "")).join(".");
}

function compilePattern(pathTemplate: string): { pattern: RegExp; paramNames: string[] } {
  const paramNames: string[] = [];
  const regexSrc = pathTemplate
    .split("/")
    .map((seg) => {
      const m = /^\{(\w+)\}$/.exec(seg);
      if (m) {
        paramNames.push(m[1]!);
        return "([^/]+)";
      }
      return seg.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    })
    .join("/");
  return { pattern: new RegExp(`^${regexSrc}/?$`), paramNames };
}

/**
 * Parses LOGIC.md. Header blocks are fenced with ```route ... ``` and contain
 * simple `key: value` lines (optionally indented for nested maps/lists).
 * The prose sections are left in the file untouched — the agent reads them.
 */
export function loadManifest(logicPath: string): RouteDef[] {
  const text = fs.readFileSync(logicPath, "utf8");
  const lines = text.split(/\r?\n/);
  const routes: RouteDef[] = [];

  let i = 0;
  while (i < lines.length) {
    const line = lines[i]!;
    if (!/^```route\s*$/.test(line)) {
      i++;
      continue;
    }
    // consume block
    i++;
    const block: string[] = [];
    while (i < lines.length && !/^```\s*$/.test(lines[i]!)) {
      block.push(lines[i]!);
      i++;
    }
    i++; // closing fence
    routes.push(parseRouteBlock(block));
  }

  if (routes.length === 0) throw new Error(`no \`\`\`route blocks found in ${logicPath}`);

  // uniqueness + basic lint (SPEC.md §6.2: GET routes get read-only servers only)
  const seen = new Map<string, RouteDef>();
  for (const r of routes) {
    if (seen.has(r.id)) throw new Error(`duplicate route id: ${r.id}`);
    seen.set(r.id, r);
    if (r.method === "GET") {
      for (const server of Object.keys(r.toolsets)) {
        if (server.includes("write")) {
          throw new Error(`lint: GET route ${r.id} references write server ${server}`);
        }
      }
    }
    for (const [, tools] of Object.entries(r.toolsets)) {
      for (const t of tools) {
        if (["execute_sql", "http_request"].includes(t)) {
          throw new Error(`lint: generic tool ${t} is not allowed (SPEC.md §6.1)`);
        }
      }
    }
  }
  return routes;
}

function parseRouteBlock(block: string[]): RouteDef {
  let method = "";
  let pathTemplate = "";
  const toolsets: Record<string, string[]> = {};
  let statuses: number[] = [];
  let idempotent = false;
  const schemas: Record<number, FieldSpec[]> = {};
  let currentTop = "";
  let currentSubKey = "";

  for (const raw of block) {
    if (raw.trim() === "") continue;
    const indent = raw.length - raw.trimStart().length;
    const trimmed = raw.trim();

    if (indent === 0) {
      const m = /^([\w-]+):\s*(.*)$/.exec(trimmed);
      if (!m) throw new Error(`manifest: cannot parse line: ${raw}`);
      currentTop = m[1]!;
      const val = m[2]!;
      switch (currentTop) {
        case "route": {
          const rm = /^(\w+)\s+(\S+)$/.exec(val);
          if (!rm) throw new Error(`manifest: bad route line: ${raw}`);
          method = rm[1]!;
          pathTemplate = rm[2]!;
          break;
        }
        case "toolsets":
          currentSubKey = "";
          break;
        case "statuses":
          statuses = parseInlineList(val).map(Number);
          break;
        case "idempotent":
          idempotent = val === "true";
          break;
        case "response_schema":
          currentSubKey = "";
          break;
        default:
          throw new Error(`manifest: unknown header key: ${currentTop}`);
      }
    } else {
      // nested line under toolsets or response_schema
      const m = /^([\w-]+):\s*(.*)$/.exec(trimmed);
      if (!m) throw new Error(`manifest: cannot parse nested line: ${raw}`);
      const key = m[1]!;
      const val = m[2]!;
      if (currentTop === "toolsets") {
        toolsets[key] = parseInlineList(val);
        currentSubKey = key;
      } else if (currentTop === "response_schema") {
        if (val.trim() === "") {
          currentSubKey = "";
        } else if (/^\{/.test(val.trim())) {
          const map = parseFlowMap(val);
          const fields: FieldSpec[] = [];
          for (const [name, typeVal] of Object.entries(map)) {
            const f = parseFieldType(typeVal);
            f.name = name;
            fields.push(f);
          }
          schemas[Number(key)] = fields;
          currentSubKey = "";
        } else {
          throw new Error(`manifest: bad response_schema line: ${raw}`);
        }
      }
    }
  }

  if (!method || !pathTemplate) throw new Error("manifest: route block missing `route:` line");
  const { pattern, paramNames } = compilePattern(pathTemplate);
  return {
    id: deriveRouteId(method, pathTemplate),
    method: method.toUpperCase(),
    pathTemplate,
    pattern,
    paramNames,
    toolsets,
    statuses,
    idempotent,
    schemas,
  };
}

export function matchRoute(
  routes: RouteDef[],
  method: string,
  pathname: string,
): { route: RouteDef; params: Record<string, string> } | null {
  for (const route of routes) {
    if (route.method !== method.toUpperCase()) continue;
    const m = route.pattern.exec(pathname);
    if (!m) continue;
    const params: Record<string, string> = {};
    route.paramNames.forEach((name, idx) => {
      params[name] = decodeURIComponent(m[idx + 1]!);
    });
    return { route, params };
  }
  return null;
}
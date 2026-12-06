import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
export const ROOT = path.resolve(here, "..");

// Load .env.local (gitignored) before reading provider env vars.
const envLocal = path.join(ROOT, ".env.local");
if (fs.existsSync(envLocal)) {
  try {
    process.loadEnvFile(envLocal);
  } catch {
    // Node < 20.16 without process.loadEnvFile: rely on the real environment.
  }
}

function intEnv(name: string, fallback: number): number {
  const v = process.env[name];
  return v === undefined || v === "" ? fallback : Number(v);
}

export const GLUE_PORT = intEnv("GLUE_PORT", 3000);
export const DB_READ_PORT = intEnv("DB_READ_PORT", 3101);
export const DB_WRITE_PORT = intEnv("DB_WRITE_PORT", 3102);

export const DATA_DIR = process.env.ZAR_DATA_DIR ?? path.join(ROOT, "data");
export const TRACES_DIR = process.env.ZAR_TRACES_DIR ?? path.join(ROOT, "traces");
export const DB_PATH = path.join(DATA_DIR, "orders.db");
export const USERS_PATH = path.join(DATA_DIR, "users.json");
export const LOGIC_PATH = path.join(ROOT, "LOGIC.md");

// --- LLM provider (protocol-agnostic; SPEC.md vendor stance) ----------------
// LLM_PROTOCOL: "openai" (chat-completions gateways) | "anthropic" (Messages
// API). Auto: "openai" when LLM_BASE_URL is set, else "anthropic".
export const LLM_BASE_URL = process.env.LLM_BASE_URL ?? "";
export const LLM_AUTH_TOKEN = process.env.LLM_AUTH_TOKEN ?? "";
export const LLM_PROTOCOL: "openai" | "anthropic" =
  (process.env.LLM_PROTOCOL as "openai" | "anthropic" | undefined) ?? (LLM_BASE_URL ? "openai" : "anthropic");

// Pinned model snapshot (SPEC.md §8.1). Change = deploy = full test suite.
// The default depends on the protocol; for gateway use, set LLM_MODEL to the
// gateway's exact model id (e.g. "anthropic/claude-opus-5.5").
export const MODEL =
  process.env.LLM_MODEL ?? process.env.ZAR_MODEL ?? (LLM_PROTOCOL === "openai" ? "anthropic/claude-opus-5.5" : "claude-opus-5-5");

export const MAX_TOOL_ROUNDS = intEnv("ZAR_MAX_TOOL_ROUNDS", 8); // SPEC.md §8.4
export const MAX_BODY_BYTES = intEnv("ZAR_MAX_BODY_BYTES", 64 * 1024); // SPEC.md §3 step 1
export const LLM_TIMEOUT_MS = intEnv("ZAR_LLM_TIMEOUT_MS", 28_000); // SPEC.md §8.4
export const TOKEN_TTL_SECONDS = intEnv("ZAR_TOKEN_TTL", 60); // SPEC.md §6.3: exp <= 60s
export const RATE_LIMIT_PER_SEC = intEnv("ZAR_RATE_PER_SEC", 5);
export const RATE_LIMIT_BURST = intEnv("ZAR_RATE_BURST", 10);
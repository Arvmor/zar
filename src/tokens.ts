// Per-request MCP tokens (SPEC.md §6.3): signed asymmetrically (Ed25519),
// glue holds the private key, MCP servers hold only the public key.
import crypto from "node:crypto";

export interface McpTokenClaims {
  sub: string; // authenticated user id — NEVER taken from the request body
  aud: string; // MCP server name this token is valid for ("db-read" | "db-write")
  route: string; // route id
  scopes: string[]; // "server:tool" entries, default-deny
  req_id: string;
  idem: string | null; // Idempotency-Key header, for write routes
  iat: number;
  exp: number;
}

export class TokenError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "TokenError";
  }
}

export interface SigningKey {
  privateKey: crypto.KeyObject;
  publicKey: crypto.KeyObject;
}

export function generateSigningKey(): SigningKey {
  return crypto.generateKeyPairSync("ed25519");
}

const b64url = (buf: Buffer): string => buf.toString("base64url");

export function signToken(
  privateKey: crypto.KeyObject,
  claims: Omit<McpTokenClaims, "iat" | "exp">,
  ttlSeconds: number,
): string {
  const now = Math.floor(Date.now() / 1000);
  const full: McpTokenClaims = { ...claims, iat: now, exp: now + ttlSeconds };
  const header = b64url(Buffer.from(JSON.stringify({ alg: "EdDSA", typ: "JWT" })));
  const payload = b64url(Buffer.from(JSON.stringify(full)));
  const signingInput = `${header}.${payload}`;
  const sig = crypto.sign(null, Buffer.from(signingInput, "utf8"), privateKey);
  return `${signingInput}.${b64url(sig)}`;
}

export function verifyToken(publicKey: crypto.KeyObject, token: string): McpTokenClaims {
  const parts = token.split(".");
  if (parts.length !== 3) throw new TokenError("malformed token");
  const signingInput = `${parts[0]}.${parts[1]}`;
  let sig: Buffer;
  try {
    sig = Buffer.from(parts[2]!, "base64url");
  } catch {
    throw new TokenError("malformed signature");
  }
  if (!crypto.verify(null, Buffer.from(signingInput, "utf8"), publicKey, sig)) {
    throw new TokenError("bad signature");
  }
  let claims: McpTokenClaims;
  try {
    claims = JSON.parse(Buffer.from(parts[1]!, "base64url").toString("utf8"));
  } catch {
    throw new TokenError("malformed claims");
  }
  // 5s clock tolerance
  if (typeof claims.exp !== "number" || claims.exp * 1000 < Date.now() - 5_000) {
    throw new TokenError("token expired");
  }
  return claims;
}
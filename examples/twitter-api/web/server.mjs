// Static server for the X-style mock plus a same-origin proxy: `/api/*` goes to
// the adapter with the prefix stripped. The adapter has no CORS handling (a
// preflight OPTIONS would reach the agent as a real request), so the browser
// must never call it cross-origin.
//
//   node server.mjs                      # http://localhost:5173 → adapter on :8080
//   ADAPTER_URL=https://api.example.com PORT=3000 node server.mjs

import { createReadStream, statSync } from "node:fs";
import { request as httpRequest } from "node:http";
import { request as httpsRequest } from "node:https";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";

const PORT = Number(process.env.PORT ?? 5173);
const ADAPTER = new URL(process.env.ADAPTER_URL ?? "http://localhost:8080");
const ROOT = fileURLToPath(new URL(".", import.meta.url));

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
};

function proxy(req, res) {
  const target = new URL(req.url.slice("/api".length) || "/", ADAPTER);
  const headers = { ...req.headers, host: target.host };
  delete headers.origin;
  delete headers.referer;
  const send = target.protocol === "https:" ? httpsRequest : httpRequest;
  const upstream = send(target, { method: req.method, headers }, (up) => {
    res.writeHead(up.statusCode ?? 502, up.headers);
    up.pipe(res);
  });
  upstream.on("error", (err) => {
    res.writeHead(502, { "content-type": "application/json" });
    res.end(JSON.stringify({ error: "adapter_unreachable", detail: err.message }));
  });
  req.pipe(upstream);
}

function serveStatic(req, res) {
  const path = new URL(req.url, "http://x").pathname;
  const file = normalize(join(ROOT, path === "/" ? "index.html" : path));
  if (!file.startsWith(ROOT) || file.endsWith("server.mjs")) {
    res.writeHead(404).end();
    return;
  }
  try {
    if (!statSync(file).isFile()) throw new Error("not a file");
  } catch {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
}

createServer((req, res) => {
  if (req.url === "/api" || req.url.startsWith("/api/")) proxy(req, res);
  else serveStatic(req, res);
}).listen(PORT, () => {
  console.log(`X mock on http://localhost:${PORT}  (API → ${ADAPTER.origin})`);
});

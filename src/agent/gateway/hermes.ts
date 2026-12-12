import { timingSafeEqual } from "node:crypto";
import { once } from "node:events";
import type { NextApiRequest, NextApiResponse } from "next";

// Only expose documented API methods. Never proxy arbitrary dashboard or filesystem routes.
const endpoints: [RegExp, string][] = [
  [/^v1\/(models|capabilities|skills|toolsets)$/, "GET"],
  [/^v1\/(chat\/completions|responses|runs)$/, "POST"],
  [/^v1\/responses\/[^/]+$/, "GET DELETE"],
  [/^v1\/runs\/[^/]+(\/events)?$/, "GET"],
  [/^v1\/runs\/[^/]+\/(stop|approval|clarify|resolve-unknown)$/, "POST"],
  [/^api\/(sessions|jobs)$/, "GET POST"],
  [/^api\/(sessions|jobs)\/[^/]+$/, "GET PATCH DELETE"],
  [/^api\/sessions\/[^/]+\/messages$/, "GET"],
  [/^api\/sessions\/[^/]+\/(fork|chat|chat\/stream)$/, "POST"],
  [/^api\/jobs\/[^/]+\/(pause|resume|run)$/, "POST"],
  [/^(api\/model\/options|health|health\/detailed)$/, "GET"],
];

export function nativeMethods(parts: string[]) {
  if (parts.some(p => !/^[A-Za-z0-9_:-][A-Za-z0-9_.:-]*$/.test(p))) return [];
  const path = parts.join("/");
  return endpoints.find(([pattern]) => pattern.test(path))?.[1].split(" ") ?? [];
}

export function nativeOrigin(value: string) {
  const url = new URL(value);
  const local = ["127.0.0.1", "[::1]", "localhost"].includes(url.hostname);
  if (url.pathname !== "/" || url.search || url.hash || url.username || url.password ||
      !(url.protocol === "https:" || (local && url.protocol === "http:"))) {
    throw new Error("Invalid Hermes API origin");
  }
  return url.origin;
}

export async function forwardHermes(req: NextApiRequest, res: NextApiResponse, parts: string[]) {
  const allowed = nativeMethods(parts);
  if (!allowed.length) return res.status(404).end();
  if (!req.method || !allowed.includes(req.method)) {
    res.setHeader("Allow", allowed.join(", "));
    return res.status(405).end();
  }
  const key = process.env.HERMES_API_KEY?.trim();
  let origin: string;
  try {
    origin = nativeOrigin(process.env.HERMES_API_ORIGIN || "");
    if (!key) throw new Error();
  } catch {
    return res.status(503).json({ error: "Hermes gateway is not configured" });
  }
  const auth = req.headers.authorization || "";
  const expected = Buffer.from("Bearer " + key);
  const actual = Buffer.from(auth);
  if (actual.length !== expected.length || !timingSafeEqual(actual, expected)) {
    return res.status(401).json({ error: "Invalid Hermes credential" });
  }

  const url = new URL("/" + parts.join("/"), origin);
  for (const [name, value] of Object.entries(req.query)) {
    if (name === "route" || value === undefined) continue;
    for (const v of Array.isArray(value) ? value : [value]) url.searchParams.append(name, v);
  }
  const headers = new Headers({ authorization: auth, "content-type": "application/json" });
  for (const name of ["accept", "x-hermes-session-id", "x-hermes-session-key", "idempotency-key", "last-event-id"]) {
    const value = req.headers[name];
    if (typeof value === "string") headers.set(name, value);
  }
  const controller = new AbortController();
  const cancel = () => controller.abort();
  res.once("close", cancel);
  try {
    const upstream = await fetch(url, {
      method: req.method, headers, redirect: "error", signal: controller.signal,
      body: req.method === "GET" || req.body === undefined ? undefined : JSON.stringify(req.body),
    });
    res.statusCode = upstream.status;
    res.setHeader("Cache-Control", "private, no-store, no-transform");
    res.setHeader("X-Accel-Buffering", "no");
    for (const name of ["content-type", "x-hermes-session-id", "x-hermes-session-key", "idempotency-replayed",
      "x-request-id", "retry-after", "allow"]) {
      const value = upstream.headers.get(name);
      if (value) res.setHeader(name, value);
    }
    res.flushHeaders();
    const reader = upstream.body?.getReader();
    while (reader) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!res.write(value)) await once(res, "drain", { signal: controller.signal });
    }
    res.end();
  } catch {
    if (controller.signal.aborted) return;
    if (res.headersSent) res.destroy();
    else res.status(502).json({ error: "Hermes gateway unavailable" });
  } finally {
    res.off("close", cancel);
  }
}

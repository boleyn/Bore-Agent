import { createServer } from "node:http";
import { parse } from "cookie";
import { parse as parseQuery } from "node:querystring";
import type { GetServerSideProps, GetServerSidePropsContext, NextApiRequest, NextApiResponse } from "next";
import { startScheduleWorker } from "@server/schedules/worker";
import { startLibraryTrashWorker } from "@server/library/trash";
import testNative from "@server/aiProxy/testNative";

type Extension = {
  default: (req: NextApiRequest, res: NextApiResponse) => unknown;
  config?: { api?: { bodyParser?: false | { sizeLimit?: string } } };
};

function compile([path, extension]: [string, Extension]) {
  const keys: string[] = [];
  const source = path.split("/").map(part => {
    if (!part.startsWith("[")) return part ? "/" + part : "";
    keys.push(part.replace(/[\[\]]/g, ""));
    if (part.startsWith("[[...")) return "(?:/(.+))?";
    return part.startsWith("[...") ? "/(.+)" : "/([^/]+)";
  }).join("");
  return { pattern: new RegExp("^" + source + "/?$"), keys, extension };
}

class BodyError extends Error {
  constructor(public status: number) { super(); }
}

async function readBody(req: NextApiRequest, extension?: Extension) {
  const parser = extension?.config?.api?.bodyParser;
  if (parser === false) return;
  const size = parser?.sizeLimit || "16mb";
  const limit = parseInt(size, 10) * (size.endsWith("kb") ? 1024 : 1024 ** 2);
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    total += chunk.length;
    if (total > limit) throw new BodyError(413);
    chunks.push(chunk);
  }
  const raw = Buffer.concat(chunks).toString("utf8");
  const mime = req.headers["content-type"]?.split(";")[0].trim();
  if (mime === "application/x-www-form-urlencoded") return parseQuery(raw);
  if (mime !== "application/json" && !mime?.endsWith("+json")) return raw;
  try { return JSON.parse(raw || "{}"); } catch { throw new BodyError(400); }
}

// Small HTTP adapter for existing SDK handlers. Never buffer outgoing streams.
function adapt(res: NextApiResponse) {
  res.status = code => { res.statusCode = code; return res; };
  res.json = value => {
    res.setHeader("Content-Type", "application/json; charset=utf-8");
    res.end(JSON.stringify(value));
  };
  res.send = value => {
    if (typeof value === "string" || Buffer.isBuffer(value)) res.end(value);
    else res.json(value);
  };
  res.redirect = (status: number | string, path?: string) => {
    res.writeHead(typeof status === "number" ? status : 307, { Location: path ?? String(status) });
    res.end();
    return res;
  };
}

export function serve(entries: [string, Extension][], views: Record<string, GetServerSideProps>) {
  const routes = entries.map(compile).sort((a, b) => a.keys.length - b.keys.length);
  const internal = process.env.BORE_INTERNAL_TOKEN;
  if (!internal) throw new Error("BORE_INTERNAL_TOKEN required");

  const server = createServer(async (incoming, outgoing) => {
    const req = incoming as NextApiRequest;
    const res = outgoing as NextApiResponse;
    adapt(res);
    try {
      const url = new URL(req.url || "/", "http://localhost");
      const path = url.pathname;
      if (path === "/_bore/ready") return res.json({ ok: true });
      if (req.headers["x-bore-internal"] !== internal) return res.status(404).end();
      req.cookies = parse(req.headers.cookie || "");
      req.query = parseQuery(url.search.slice(1));
      if (path.startsWith("/_bore/view/") && req.method === "POST") {
        const name = path.slice("/_bore/view/".length);
        if (!Object.hasOwn(views, name)) return res.status(404).end();
        const { query, params, resolvedUrl, host } = await readBody(req);
        req.headers.host = host;
        return res.json(await views[name]({ req, res, query, params, resolvedUrl } as GetServerSidePropsContext));
      }
      if (path === "/_bore/native-test" && req.method === "POST") {
        req.body = await readBody(req);
        return await testNative(req, res);
      }
      for (const { pattern, keys, extension } of routes) {
        const match = pattern.exec(path);
        if (!match) continue;
        keys.forEach((key, i) => {
          const value = match[i + 1];
          if (key.startsWith("...")) req.query[key.slice(3)] = value?.split("/").map(decodeURIComponent);
          else req.query[key] = decodeURIComponent(value);
        });
        req.body = await readBody(req, extension);
        await extension.default(req, res);
        return;
      }
      res.status(404).json({ error: "资源不存在" });
    } catch (error) {
      if (res.headersSent) return res.end();
      const status = error instanceof BodyError ? error.status : error instanceof URIError ? 400 : 500;
      if (status === 500) console.error("Integration failure", error instanceof Error ? error.name : "unknown");
      res.status(status).json({ error: status === 500 ? "扩展服务错误" : "请求无效" });
    }
  });
  server.listen(3002, "127.0.0.1", () => {
    if (process.env.MONGODB_URI) {
      startScheduleWorker();
      startLibraryTrashWorker();
    }
  });
}

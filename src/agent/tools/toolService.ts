/** Only the Rust service knows the external endpoint and provider key. */
export function requestToolService(
  service: "embeddings" | "web-search" | "web-fetch",
  body: { input: string[] } | { query: string } | { url: string },
  signal?: AbortSignal,
) {
  const token = process.env.BORE_INTERNAL_TOKEN;
  if (!token) throw new Error("缺少工具服务身份");
  return fetch("http://127.0.0.1:8093/model/" + service, {
    method: "POST",
    redirect: "error",
    signal,
    headers: { "Content-Type": "application/json", "x-bore-internal": token },
    body: JSON.stringify(body),
  });
}

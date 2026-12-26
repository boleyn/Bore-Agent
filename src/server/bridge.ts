/** Private loopback calls. Never accept a destination or identity from tool input. */
export async function bridgeResponse(path: string, userId: string, body: unknown, signal?: AbortSignal): Promise<Response> {
  const token = process.env.BORE_INTERNAL_TOKEN;
  if (!token || !userId) throw new Error("缺少服务身份");
  if (!path.startsWith("/")) throw new Error("无效的服务路径");
  const response = await fetch("http://127.0.0.1:8093" + path, {
    method: "POST",
    redirect: "error",
    headers: { "Content-Type": "application/json", "x-bore-internal": token, "x-bore-user": userId },
    body: JSON.stringify(body),
    signal,
  });
  if (!response.ok) {
    const result = await response.json().catch(() => null);
    throw new Error(typeof result?.error === "string" ? result.error : "服务请求失败");
  }
  return response;
}

export async function bridge<T>(path: string, userId: string, body: unknown, signal?: AbortSignal): Promise<T> {
  const response = await bridgeResponse(path, userId, body, signal);
  return response.json();
}

// The loopback listener owns all identity, permission and lease state.
export function deviceEndpoint(userId: string) {
  const token = process.env.BORE_INTERNAL_TOKEN;
  if (!token) throw new Error("device_gateway_unavailable");
  return {
    url: "http://127.0.0.1:8093/device",
    headers: { "x-bore-internal": token, "x-bore-user": userId },
  };
}

export async function deviceRequest(userId: string, body: object, signal?: AbortSignal) {
  const { url, headers } = deviceEndpoint(userId);
  const timer = AbortSignal.timeout(210_000);
  const response = await fetch(url, {
    method: "POST",
    signal: signal ? AbortSignal.any([signal, timer]) : timer,
    redirect: "error",
    headers: { ...headers, "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const result = await response.json() as { error?: string; data?: unknown; workdir?: string };
  if (!response.ok) throw new Error(result.error || "device_gateway_unavailable");
  return result;
}

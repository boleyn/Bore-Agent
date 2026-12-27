import { withAuthHeaders } from "@features/auth/client/authClient";

export type CliSession = { id: string; project: string; expiresAt: number; pending?: boolean };
export type CliAccess = { sessions: CliSession[]; projects: { token: string; name: string }[] };

export function normalizedCode(value: string) {
  const compact = value.replace(/[ -]/g, "");
  // Match the CLI's unambiguous alphabet and ASCII-only case conversion.
  return /^[A-HJ-NP-Za-hj-np-z2-9]{10}$/.test(compact) ? compact.toUpperCase() : "";
}

export async function loadAccess(signal: AbortSignal): Promise<CliAccess> {
  const response = await fetch("/api/cli/sessions", { headers: withAuthHeaders(), cache: "no-store", signal });
  if (!response.ok) throw new Error();
  const result = await response.json() as CliAccess;
  if (!Array.isArray(result.sessions) || !Array.isArray(result.projects)) throw new Error();
  return result;
}

export async function devicePost(
  path: "/api/cli/approve" | "/api/cli/revoke" | "/api/core/localDevice/invite" | "/api/core/localDevice/manage",
  body: object,
) {
  const response = await fetch(path, {
    method: "POST",
    headers: withAuthHeaders({ "content-type": "application/json" }),
    body: JSON.stringify(body),
    redirect: "error",
  });
  if (!response.ok) throw new Error(String(response.status));
  if (path === "/api/core/localDevice/manage") return;
  const result = await response.json();
  if (path === "/api/core/localDevice/invite") {
    if (typeof result.code !== "string" || !result.code.trim()) throw new Error();
    return window.location.origin + "/account/devices#connect=" + encodeURIComponent(result.code);
  }
  if (result.ok !== true) throw new Error();
}

export const cliBuilds = {
  "darwin-arm64": "macOS · Apple 芯片",
  "darwin-amd64": "macOS · Intel",
  "windows-amd64": "Windows · x64",
  "linux-amd64": "Linux · x64",
  "linux-arm64": "Linux · ARM64",
};

export type CliBuild = keyof typeof cliBuilds;

export function defaultCliBuild(userAgent: string): CliBuild | "" {
  if (/Android|iPad|iPhone|iPod/.test(userAgent)) return "";
  if (/Windows/.test(userAgent)) return "windows-amd64";
  if (/Macintosh/.test(userAgent)) return "darwin-arm64";
  if (/Linux/.test(userAgent)) return /aarch64|arm64/i.test(userAgent) ? "linux-arm64" : "linux-amd64";
  return "";
}

// Reject redirects and HTML fallbacks. A missing build must never download
// the application's login page under an executable filename.
export async function availableDownload(build: CliBuild, signal: AbortSignal, request: typeof fetch = fetch) {
  const path = "/downloads/bore-" + build + (build === "windows-amd64" ? ".exe" : "");
  const response = await request(path, { method: "HEAD", redirect: "error", cache: "no-store", signal });
  if (response.status !== 200 || response.headers.get("content-length") === "0" ||
      /html|json/i.test(response.headers.get("content-type") || "")) throw new Error();
  return path;
}

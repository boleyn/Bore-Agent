// Only infer a protocol for familiar sites. Other domains still work with an
// explicit scheme, while inputs such as "check.txt" remain file searches.
const commonDomain = /\.(?:com|org|net|edu|gov|cn|hk|tw|io|ai|dev|app|co|uk|me|us|de|fr|jp|cc|xyz|info|tech|site|cloud|test|xn--[a-z0-9-]+)$/i;
const localHost = /^(?:localhost|127\.0\.0\.1|\[::1\])(?=[:/?#]|$)/i;

export function parseWorkspaceUrl(text: string): string | undefined {
  const input = text.trim();
  if (!input || /[\\\r\n\t]/.test(input)) return;
  if (/^(百度|baidu)$/i.test(input)) return "https://www.baidu.com/";
  const explicit = /^https?:\/\//i.test(input);
  const authority = input.replace(/^https?:\/\//i, "").split(/[/?#]/, 1)[0];
  if (!authority || authority.includes("@")) return;

  const local = localHost.test(input);
  try {
    const url = new URL(explicit ? input : (local ? "http://" : "https://") + input);
    if (url.username || url.password) return;
    if (!explicit && !local && !commonDomain.test(url.hostname)) return;
    return url.href;
  } catch {
    return;
  }
}

// A failed HEAD check can also mean the host network uses a local DNS proxy.
// Let the browser enforce the site's frame policy when no verdict was available.
export function canPreviewWebsite(hostname: string, embeddable: unknown) {
  if (typeof embeddable === "boolean") return embeddable;
  return hostname !== "github.com" && hostname !== "www.github.com";
}

export function searchWorkspaceFiles(paths: string[], query: string, cwd?: string): string[] {
  const term = query.trim().replace(/^\.\//, "").toLowerCase();
  if (!term) return paths;
  const root = cwd?.replace(/\/+$/, "").toLowerCase() ?? "";
  const exact: string[] = [];
  const prefix: string[] = [];
  const partial: string[] = [];
  const folders: string[] = [];
  for (const path of paths) {
    const relative = path.replace(/^\.?\/+/, "").toLowerCase();
    const name = relative.slice(relative.lastIndexOf("/") + 1);
    const key = "/" + relative;
    if (term === root + key || term === key || term === relative || term === name) exact.push(path);
    else if (name.startsWith(term)) prefix.push(path);
    else if (name.includes(term)) partial.push(path);
    else if (term.startsWith("/") ? key.startsWith(term) || (root + key).startsWith(term) : relative.includes(term)) {
      folders.push(path);
    }
  }
  return [...exact, ...prefix, ...partial, ...folders];
}

export function framePermissions(url: string, workspaceOrigin: string) {
  const origin = new URL(url).origin;
  if (origin === workspaceOrigin) return "allow-scripts";
  // Baidu's search client requires its own cookies and storage to perform
  // in-page searches. Keep all other origins opaque, including local servers.
  if (origin === "https://www.baidu.com" || origin === "https://baidu.com") {
    return "allow-scripts allow-forms allow-same-origin";
  }
  return "allow-scripts allow-forms";
}

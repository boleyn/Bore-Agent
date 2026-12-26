import type { ProjectWorkspace } from "@/types/projectWorkspace";

export function workspaceDisplayPath(path: string, cwd?: string) {
  const root = cwd?.replace(/\/+$/, "") ?? "";
  if (root && path.startsWith(root + "/")) return path;
  return root + "/" + path.replace(/^\.?\/+/, "");
}

/** The editor and archived artifacts use project-relative keys. Only strip
 * an absolute cloud path when it belongs to this exact project. */
export function workspaceFileCandidates(path: string, workspace?: ProjectWorkspace): string[] {
  let decoded = path;
  try {
    decoded = decodeURIComponent(path);
  } catch {
    // A literal percent sign is legal in a filename.
  }
  const candidates = new Set<string>();
  for (const value of new Set([path, decoded])) {
    let relative = value.replace(/^\/+/, "").replace(/^\.\//, "");
    if (!relative || relative.split("/").includes("..")) continue;
    if (workspace?.kind === "remote-vm" && relative.startsWith("home/user/projects/")) {
      const [dir, ...parts] = relative.slice("home/user/projects/".length).split("/");
      if (!dir || (dir !== workspace.directoryName && dir !== workspace.legacyDirectoryName)) continue;
      relative = parts.join("/");
      if (!relative) continue;
    }
    candidates.add("/" + relative);
    candidates.add(relative);
    if (relative.startsWith("mnt/data/")) {
      const file = relative.slice("mnt/data/".length);
      candidates.add("/" + file);
      candidates.add(file);
    }
  }
  return [...candidates];
}

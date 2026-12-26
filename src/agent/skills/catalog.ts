import path from "node:path";
import type { Sandbox } from "../sandbox";
import { discoverWorkspaceSkills, type SkillSummary } from "./workspace";

export type BundledSkill = SkillSummary & { content: string; resources?: Record<string, string> };
export type HermesSkill = Omit<BundledSkill, "path" | "tools"> & { source: "builtin" | "user" | "project" };
export type LoadedSkill = { skill: SkillSummary; content: string; references?: string[] };
export type SkillCatalog = {
  list: () => Promise<SkillSummary[]>;
  load: (name: string) => Promise<LoadedSkill | undefined>;
  readReference?: (name: string, resource: string) => Promise<string | undefined>;
};

/** Only manifests enter the initial context. References are enumerated, not read. */
export function createSkillCatalog(sandbox: Sandbox, bundled: readonly BundledSkill[] = [], fallback: readonly BundledSkill[] = [], excludedWorkspacePaths: ReadonlySet<string> = new Set()) {
  const contributions = [...bundled, ...fallback];
  const list = async () => {
    const skills = new Map(
      (await discoverWorkspaceSkills(sandbox))
        .filter((skill) => !excludedWorkspacePaths.has(skill.path))
        .map((skill) => [skill.name.toLowerCase(), skill])
    );
    for (const { content, resources, ...skill } of bundled) skills.set(skill.name.toLowerCase(), skill);
    for (const { content, resources, ...skill } of fallback) {
      if (!skills.has(skill.name.toLowerCase())) skills.set(skill.name.toLowerCase(), skill);
    }
    return [...skills.values()].sort((a, b) => a.name.localeCompare(b.name));
  };
  const find = async (name: string) => (await list()).find(skill => skill.name.toLowerCase() === name.trim().toLowerCase());
  const references = async (skill: SkillSummary) => {
    const contribution = contributions.find(item => item.path === skill.path);
    if (contribution) return Object.keys(contribution.resources || {}).sort();
    const root = path.posix.dirname(skill.path);
    const queue = [root];
    const result: string[] = [];
    let visited = 0;
    while (queue.length && result.length < 100 && visited++ < 100) {
      const dir = queue.shift()!;
      for (const entry of await sandbox.fs.readdir(dir)) {
        if (entry.name.startsWith(".") || entry.name === "node_modules") continue;
        if (entry.type === "directory") queue.push(entry.path);
        else if (entry.path !== skill.path && result.length < 100) result.push(path.posix.relative(root, entry.path));
      }
    }
    return result.sort();
  };
  return {
    list,
    // Sample once per turn. Native Hermes resolves references from this private
    // snapshot, without including all manual bodies in the model's context.
    async snapshot(available: SkillSummary[], projectPaths: ReadonlySet<string>): Promise<HermesSkill[]> {
      const result: HermesSkill[] = [];
      let remaining = 8 * 1024 * 1024;
      const read = async (file: string) => {
        const stat = await sandbox.fs.stat(file);
        if (stat?.type === "file" && stat.size <= 128 * 1024) return sandbox.fs.readText(file);
      };
      for (const { name, description, path: manifest } of available.slice(0, 256)) {
        const builtin = manifest.startsWith("/skills/") && !projectPaths.has(manifest)
          ? "builtin:" + manifest.slice("/skills/".length) : undefined;
        const entry = contributions.find(s => s.path === manifest || s.path === builtin);
        const source = !entry ? "project" : entry.path.startsWith("builtin:") ? "builtin" : "user";
        const content = entry?.content ?? await read(manifest);
        if (!content || Buffer.byteLength(content) > 128 * 1024) continue;
        const resources: Record<string, string> = Object.create(null);
        const item = { name, description, source, content, resources } satisfies HermesSkill;
        const size = Buffer.byteLength(JSON.stringify(item));
        if (size > remaining) continue;
        remaining -= size;
        result.push(item);
        const files = entry ? Object.keys(entry.resources || {}) : await references({ name, description, path: manifest });
        for (const file of files.slice(0, 100)) {
          if (!/\.(md|txt|json|ya?ml|py|sh|js|ts|csv)$/i.test(file) ||
              file.split(/[\\/]/).some(part => !part || part.startsWith("."))) continue;
          const data = entry ? entry.resources?.[file] : await read(path.posix.join(path.posix.dirname(manifest), file));
          if (!data || Buffer.byteLength(data) > 128 * 1024) continue;
          const bytes = Buffer.byteLength(JSON.stringify({ [file]: data }));
          if (bytes > remaining) continue;
          remaining -= bytes;
          resources[file] = data;
        }
      }
      return result;
    },
    async load(name: string) {
      const skill = await find(name);
      if (!skill) return;
      const contribution = contributions.find(item => item.path === skill.path);
      return { skill, content: contribution?.content ?? await sandbox.fs.readText(skill.path), references: await references(skill) };
    },
    async readReference(name: string, resource: string) {
      const skill = await find(name);
      if (!skill) return;
      if (!resource || path.posix.isAbsolute(resource) || resource.split(/[\\/]/).some(part => part === ".." || part.startsWith("."))) throw new Error("Invalid skill reference path");
      const contribution = contributions.find(item => item.path === skill.path);
      if (contribution) return contribution.resources?.[resource];
      const target = path.posix.join(path.posix.dirname(skill.path), resource);
      return sandbox.fs.readText(target);
    },
  };
}

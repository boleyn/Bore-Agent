import { parseSkillFrontmatter } from "@/agent/skills/frontmatter";
import fs from "fs";
import path from "path";
import type { SkillDetail, SkillListItem } from "@/types/skill";

const DATA_DIR = process.env.AISTUDIO_CUSTOMIZATION_DIR?.trim() || path.join(process.cwd(), "data");
const SKILLS_STATE_FILE = path.join(DATA_DIR, "skills.json");
const WORKSPACE_SKILLS_DIR = path.join(process.cwd(), "skills");

export type ManagedSkillItem = SkillListItem & {
  enabled: boolean;
  category: "builtin" | "custom";
};

export type ManagedSkillDetail = ManagedSkillItem & SkillDetail;

type StoredSkillRecord = {
  ownerId?: string;
  token: string;
  name: string;
  description: string;
  content: string;
  enabled: boolean;
  sourceType: "custom" | "template";
  templateKey?: string;
  createdAt: string;
  updatedAt: string;
};

function readBuiltinSkills(): ManagedSkillDetail[] {
  if (!fs.existsSync(WORKSPACE_SKILLS_DIR)) return [];
  const entries = fs.readdirSync(WORKSPACE_SKILLS_DIR, { withFileTypes: true });
  const results: ManagedSkillDetail[] = [];

  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const skillDir = path.join(WORKSPACE_SKILLS_DIR, entry.name);
    const skillMdPath = path.join(skillDir, "SKILL.md");
    if (!fs.existsSync(skillMdPath)) continue;
    const content = fs.readFileSync(skillMdPath, "utf8");
    const { name = entry.name, description = "内置技能模块" } = parseSkillFrontmatter(content);
    const stat = fs.statSync(skillMdPath);
    const dirFiles = fs.readdirSync(skillDir);

    results.push({
      token: entry.name,
      name,
      description,
      sourceType: "template",
      templateKey: entry.name,
      category: "builtin",
      enabled: true,
      fileCount: dirFiles.length,
      content,
      createdAt: stat.birthtime.toISOString(),
      updatedAt: stat.mtime.toISOString(),
    });
  }
  return results;
}

// Rust owns all writes. This read-only adapter supplies the optional
// JavaScript tool runtime with the same account-scoped view.
function readStoredState(ownerId?: string): {
  disabledTokens: string[];
  customSkills: StoredSkillRecord[];
} {
  if (!fs.existsSync(SKILLS_STATE_FILE)) return { disabledTokens: [], customSkills: [] };
  const parsed = JSON.parse(fs.readFileSync(SKILLS_STATE_FILE, "utf8"));
  const overrides = ownerId ? parsed.disabledByOwner?.[ownerId] : undefined;
  const disabledTokens: string[] = Array.isArray(overrides)
    ? overrides
    : Array.isArray(parsed.disabledTokens) ? parsed.disabledTokens : [];
  const customSkills = Array.isArray(parsed.customSkills)
    ? parsed.customSkills.flatMap((item: StoredSkillRecord) => {
        if (item.ownerId != null) return item.ownerId === ownerId ? [item] : [];
        const enabled = !disabledTokens.includes(item.token) && (Array.isArray(overrides) || item.enabled !== false);
        return [{ ...item, enabled }];
      })
    : [];
  return { disabledTokens, customSkills };
}

export function getDisabledBuiltinSkillTokens(ownerId?: string): ReadonlySet<string> {
  return new Set(readStoredState(ownerId).disabledTokens);
}

export function getEnabledBuiltinSkills(disabled = getDisabledBuiltinSkillTokens()) {
  return readBuiltinSkills().flatMap((skill) => {
    if (disabled.has(skill.token)) return [];
    const directory = path.join(WORKSPACE_SKILLS_DIR, skill.token);
    const resources: Record<string, string> = {};
    for (const folder of ["references", "scripts", "agents"]) {
      const root = path.join(directory, folder);
      if (!fs.existsSync(root)) continue;
      for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
        if (!entry.isFile() || !/\.(md|txt|json|yaml|yml|py|sh|js|ts)$/i.test(entry.name)) continue;
        const location = path.join(root, entry.name);
        if (fs.statSync(location).size <= 128 * 1024) {
          resources[`${folder}/${entry.name}`] = fs.readFileSync(location, "utf8");
        }
      }
    }
    return [{
      name: skill.name,
      description: skill.description,
      content: skill.content,
      path: `builtin:${skill.token}/SKILL.md`,
      resources,
    }];
  });
}

export function getSelectedCustomSkills(names: readonly string[] | undefined, ownerId?: string) {
  if (names?.length === 0) return [];
  const requested = names && new Set(names.map((name) => name.trim().toLowerCase()));
  const selected = new Map<string, StoredSkillRecord>();
  for (const skill of readStoredState(ownerId).customSkills) {
    const name = skill.name.toLowerCase();
    if (skill.enabled && (!requested || requested.has(name)) && !selected.has(name)) selected.set(name, skill);
  }
  return Array.from(selected.values(), ({ token, name, description, content }) => ({
    name,
    description,
    content,
    path: `managed:${token}/SKILL.md`,
  }));
}

type RuntimeSkillFiles = Record<string, { code: string }>;

export const toStoredSkillRuntimeFiles = (
  files: RuntimeSkillFiles,
  skillName: string
): RuntimeSkillFiles => {
  const safeSkillName = skillName.trim();
  if (!safeSkillName) return files;

  const publicRoot = `/${safeSkillName}/`;
  const storedRoot = `/skills/${safeSkillName}/`;
  return Object.fromEntries(
    Object.entries(files).map(([filePath, file]) => {
      if (filePath.startsWith(storedRoot)) return [filePath, file];
      if (filePath.startsWith(publicRoot)) return [`/skills${filePath}`, file];
      if (filePath === "/SKILL.md" || filePath === "/_meta.json" || filePath.startsWith("/scripts/")) {
        return [`${storedRoot}${filePath.replace(/^\/+/, "")}`, file];
      }
      return [filePath, file];
    })
  );
};

const SKILL_FILE_PATTERN = /^\/skills\/[^/]+\/SKILL\.md$/i;
const SKILL_ROOT_PATTERN = /^\/skills\/[^/]+\/?/i;

const detectSkillRoot = (files: RuntimeSkillFiles) => {
  const bySkillFile = Object.keys(files).find((path) => SKILL_FILE_PATTERN.test(path));
  if (bySkillFile) {
    const idx = bySkillFile.toLowerCase().lastIndexOf("/skill.md");
    if (idx > 0) return `${bySkillFile.slice(0, idx + 1)}`.replace(/\/{2,}/g, "/");
  }
  const byAny = Object.keys(files).find((path) => SKILL_ROOT_PATTERN.test(path));
  if (!byAny) return "";
  const match = byAny.match(SKILL_ROOT_PATTERN)?.[0] || "";
  return `${match.replace(/\/+$/, "")}/`;
};

export const toPublicSkillRuntimeFiles = (files: RuntimeSkillFiles): RuntimeSkillFiles => {
  const root = detectSkillRoot(files);
  if (!root) return files;
  const skillName = root.replace(/^\/skills\//i, "").replace(/\/+$/, "");
  if (!skillName) return files;
  const mapped = Object.fromEntries(
    Object.entries(files).map(([path, file]) => {
      if (!path.startsWith(root)) return [path, file];
      const rel = path.slice(root.length);
      return [`/${skillName}/${rel}`, file];
    })
  );
  return Object.fromEntries(Object.entries(mapped).sort(([a], [b]) => a.localeCompare(b)));
};

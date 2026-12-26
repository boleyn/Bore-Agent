type RuntimeProjectFiles = Record<string, { code?: string }>;

const normalizeRuntimePath = (filePath: string): string => {
  const normalized = filePath.replace(/\\/g, "/").trim();
  if (!normalized) return "/";
  return normalized.startsWith("/") ? normalized : `/${normalized}`;
};

/** Preserve the old overlay precedence: explicit project files win over the
 * repository skill baseline when both provide the same virtual path. */
export const excludeProjectOverrides = (
  runtimeFiles: RuntimeProjectFiles,
  projectFiles: RuntimeProjectFiles | undefined,
): RuntimeProjectFiles => {
  const projectPaths = new Set(
    Object.keys(projectFiles || {}).map(normalizeRuntimePath),
  );
  return Object.fromEntries(
    Object.entries(runtimeFiles).filter(
      ([filePath]) => !projectPaths.has(normalizeRuntimePath(filePath)),
    ),
  );
};

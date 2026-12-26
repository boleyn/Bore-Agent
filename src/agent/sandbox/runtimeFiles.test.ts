import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { prepareAgentSandboxWorkspace } from "./workspace";
import { excludeProjectOverrides } from "./runtimeFiles";

describe("runtime project files", () => {
  test("makes mounted skills readable through the sandbox virtual filesystem", async () => {
    const baseCwd = fs.mkdtempSync(path.join(os.tmpdir(), "aistudio-runtime-workspace-"));
    try {
      const workspace = await prepareAgentSandboxWorkspace({
        baseCwd,
        workspaceIdentity: "runtime-skill-test",
        projectFiles: {
          "/src/index.ts": { code: "project\n" },
        },
        runtimeFiles: { "/skills/pdf-text-extractor/SKILL.md": { code: "---\nname: pdf-text-extractor\n---\nExtract PDF text." } },
      });

      const skillText = fs.readFileSync(
        path.join(workspace.workspaceRoot, "skills/pdf-text-extractor/SKILL.md"),
        "utf8",
      );
      expect(skillText).toContain("name: pdf-text-extractor");
      expect(
        fs.readFileSync(path.join(workspace.workspaceRoot, "src/index.ts"), "utf8"),
      ).toBe("project\n");
      expect(
        fs.existsSync(
          path.join(workspace.workspaceRoot, "skills/pdf-text-extractor/SKILL.md"),
        ),
      ).toBe(true);
    } finally {
      fs.rmSync(baseCwd, { recursive: true, force: true });
    }
  });

  test("does not mount a runtime skill over an explicit project file", () => {
    const runtimeFiles = {
      "/skills/demo/SKILL.md": { code: "runtime\n" },
      "/skills/other/SKILL.md": { code: "other\n" },
    };
    const filtered = excludeProjectOverrides(runtimeFiles, {
      "skills/demo/SKILL.md": { code: "project\n" },
    });

    expect(filtered["/skills/demo/SKILL.md"]).toBeUndefined();
    expect(filtered["/skills/other/SKILL.md"]?.code).toBe("other\n");
  });
});

import { describe, expect, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { HostDirFileSystem } from "../sandbox/environments/hostDirFs";
import type { Sandbox } from "../sandbox";
import { ToolRegistry } from "./registry";
import { builtinTools } from "./builtins";
const registry = new ToolRegistry();
for (const tool of builtinTools) registry.register(tool as import("./types").ToolDefinition<any>);

const createTempSandbox = (): { sandbox: Sandbox; cleanup: () => void } => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hermes-tools-test-"));
  const hostFs = new HostDirFileSystem(root);
  const sandbox: Sandbox = {
    kind: "local",
    workspaceKey: "test",
    fs: hostFs,
    async exec() {
      return { code: 0, stdout: "ok", stderr: "" };
    },
    async persist() {},
    async exportProjectFiles() {
      return hostFs.exportTextFiles();
    },
    async dispose() {},
  };
  return {
    sandbox,
    cleanup: () => fs.rmSync(root, { recursive: true, force: true }),
  };
};

describe("Hermes tool registry & built-in tools", () => {
  test("native tools publish schemas but cannot fall back to the integration worker", async () => {
    const ctx = { permissionMode: "default" } as import("./types").ToolContext;
    const native = (name: string) => ["Read", "Write", "Edit", "Glob", "Grep", "Bash"].includes(name);
    const tools = registry.available(ctx).filter(t => native(t.name));
    expect(registry.toOpenAITools(tools)).toHaveLength(6);
    const plan = registry.available({ ...ctx, permissionMode: "plan" });
    expect(plan.map(t => t.name).filter(native)).toEqual(["Read", "Glob", "Grep"]);
    for (const tool of tools) {
      const args = Object.fromEntries(tool.parameters.required!.map(key => [key, "fixture"]));
      expect(await registry.dispatch(tool.name, args, ctx)).toEqual({
        content: `${tool.name} must run on bore-host.`, isError: true,
      });
    }
  });

  test("Skill tool discovers and reads SKILL.md", async () => {
    const { sandbox, cleanup } = createTempSandbox();
    const ctx = {
      sandbox,
      toolUseId: "tu_2",
      emit: () => {},
      requestInteraction: async () => null,
      permissionMode: "default",
    };
    try {
      await sandbox.fs.writeFile("/skills/demo/SKILL.md", "---\nname: demo\ndescription: Demo skill\n---\nHello skill");
      const listRes = await registry.dispatch("Skill", { skill: "list" }, ctx);
      expect(listRes.content).toContain("demo: Demo skill");

      const loadRes = await registry.dispatch("Skill", { skill: "demo" }, ctx);
      expect(loadRes.content).toContain("Hello skill");
    } finally {
      cleanup();
    }
  });
});

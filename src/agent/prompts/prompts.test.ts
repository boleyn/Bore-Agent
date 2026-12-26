import { describe, expect, test } from "bun:test";
import { buildSystemPrompt, buildTurnContext } from "./index";

const context = {
  sandboxKind: "connector" as const,
  permissionMode: "plan",
  selectedSkills: ["demo"],
  availableSkills: [
    { name: "demo", description: "Demo", path: "/skills/demo/SKILL.md" },
  ],
  systemDirectives: [],
  currentAttachments: [],
  projectFilePaths: [],
};

describe("capability-aware prompt composition", () => {
  test("disabled capabilities do not leave instructions referring to missing tools", () => {
    const prompt = buildSystemPrompt({ ...context, toolNames: new Set() });
    for (const name of [
      "compile_project",
      "get_site_status",
      "publish_site",
      "unpublish_site",
      "AskUserQuestion",
      "ExitPlanMode",
      "`Skill`",
      "demo",
    ])
      expect(prompt).not.toContain(name);
    expect(prompt).toContain("PLAN MODE");
    expect(prompt).toContain("LOCAL CONNECTOR");
  });
  test("active capability instructions and plugin sections compose with user context", () => {
    const prompt = buildSystemPrompt({
      ...context,
      toolNames: new Set(["Skill", "AskUserQuestion"]),
    });
    expect(prompt).not.toContain("demo: Demo");
    expect(buildTurnContext({ ...context, toolNames: new Set(["Skill"]) })).toContain("demo: Demo");
    expect(prompt).toContain("AskUserQuestion");
    expect(prompt).not.toContain("Trusted plugin instruction");
    expect(prompt).not.toContain("ExitPlanMode");
  });
  test("includes static site runtime and site tool guidance when enabled", () => {
    const prompt = buildSystemPrompt({
      ...context,
      toolNames: new Set(["compile_project", "get_site_status", "publish_site", "unpublish_site"]),
    });
    expect(prompt).toContain("statically built");
    expect(prompt).toContain("compile_project");
    expect(prompt).toContain("get_site_status");
    expect(prompt).toContain("publish_site");
    expect(prompt).toContain("unpublish_site");
  });
});

test("changing attachments, memories and file lists does not change system prefix", () => {
  const initial = { ...context, toolNames: new Set(["Read", "Skill"]) };
  expect(buildSystemPrompt(initial)).toBe(buildSystemPrompt({ ...initial, memoryBlock: "new memory", currentAttachments: ["new.pdf"], projectFilePaths: ["/new.ts"] }));
});

test("introduces Bore in the user's cloud computer project", () => {
  const prompt = buildSystemPrompt({
    ...context,
    sandboxKind: "remote-vm",
    toolNames: new Set(["Bash"]),
  });
  expect(prompt).toContain("You are Bore");
  expect(prompt).toContain("active project directory on the user's cloud computer");
  expect(prompt).not.toContain("DeviceBash");
});

test("cloud tasks use the worker's real current directory and relative file list", () => {
  const cloud = {
    ...context, sandboxKind: "remote-vm" as const, projectRoot: "/home/user/projects/云电脑 测试",
    projectFilePaths: ["/check.txt"], toolNames: new Set(["Bash", "Read"]),
  };
  const prompt = buildSystemPrompt(cloud);
  expect(prompt).toContain(cloud.projectRoot);
  expect(prompt).not.toContain("virtual absolute");
  expect(buildTurnContext(cloud)).toContain("\ncheck.txt");
});

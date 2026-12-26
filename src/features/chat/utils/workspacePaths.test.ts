import { expect, test } from "bun:test";
import { workspaceDisplayPath, workspaceFileCandidates } from "./workspacePaths";

const workspace = { kind: "remote-vm", directoryName: "云电脑 测试", legacyDirectoryName: "云电脑-测试-old" } as const;

test("cloud links open the current project's live or versioned files", () => {
  const path = "/home/user/projects/云电脑 测试/demo/check.txt";
  for (const link of [path, encodeURI(path), "/home/user/projects/云电脑-测试-old/demo/check.txt", "./demo/check.txt", "/demo/check.txt"]) {
    expect(workspaceFileCandidates(link, workspace)).toContain("/demo/check.txt");
  }
  expect(workspaceFileCandidates("/home/user/projects/云电脑 测试-2/demo/check.txt", workspace)).toEqual([]);
  expect(workspaceFileCandidates("/home/user/projects/云电脑 测试/../other/check.txt", workspace)).toEqual([]);
  expect(workspaceFileCandidates(path)).not.toContain("/demo/check.txt");
  expect(workspaceFileCandidates("/mnt/data/old.txt")).toContain("/old.txt");
});

test("the workspace displays a single absolute project root in files, search and tab titles", () => {
  const root = "/home/user/projects/云电脑 测试";
  for (const key of ["/check.txt", "check.txt", "./check.txt", root + "/check.txt"]) {
    expect(workspaceDisplayPath(key, root + "/")).toBe(root + "/check.txt");
  }
});

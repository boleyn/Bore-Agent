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
  expect(workspaceFileCandidates("/mnt/data/old.txt", workspace)[0]).toBe("/old.txt");
  expect(workspaceFileCandidates(encodeURI("/demo/报告 1.txt"), workspace)[0]).toBe("/demo/报告 1.txt");
  for (const invalid of ["https://example.org/test", "//host/path", "file:///etc/passwd", ".env", "/a/../b", "/a\\b"]) {
    expect(workspaceFileCandidates(invalid, workspace)).toEqual([]);
  }
});

test("the workspace displays a single absolute project root in files, search and tab titles", () => {
  const root = "/home/user/projects/云电脑 测试";
  for (const key of ["/check.txt", "check.txt", "./check.txt", root + "/check.txt"]) {
    expect(workspaceDisplayPath(key, root + "/")).toBe(root + "/check.txt");
  }
});

test("local file links resolve the selected directory, preserving subfolders and project scope", () => {
  const local = { kind: "connector", deviceId: "mac", grantId: "grant", workdir: "/Users/me/我的项目/" } as const;
  const path = local.workdir + "docs/报告 1.txt";
  for (const link of [path, encodeURI(path), "./docs/报告 1.txt", "/docs/报告 1.txt"]) {
    expect(workspaceFileCandidates(link, local)[0]).toBe("/docs/报告 1.txt");
  }
  expect(workspaceFileCandidates("/Users/me/我的项目2/docs/报告 1.txt", local)).not.toContain("/docs/报告 1.txt");
  for (const other of ["../outside", local.workdir + "../outside", ".env", "//host/path", "file:///etc/hosts"]) {
    expect(workspaceFileCandidates(other, local)).toEqual([]);
  }
});

import { expect, test } from "bun:test";
import { canPreviewWebsite, framePermissions, parseWorkspaceUrl, searchWorkspaceFiles } from "./workspaceSearch";

test("accepts web addresses and local development URLs", () => {
  expect(parseWorkspaceUrl("  Example.com:8080/path?x=1#hi ")).toBe("https://example.com:8080/path?x=1#hi");
  expect(parseWorkspaceUrl("HTTP://demo.internal/")).toBe("http://demo.internal/");
  expect(parseWorkspaceUrl("localhost:3000")).toBe("http://localhost:3000/");
  expect(parseWorkspaceUrl("127.0.0.1:18367/login")).toBe("http://127.0.0.1:18367/login");
  expect(parseWorkspaceUrl("https://example.org/@user")).toBe("https://example.org/@user");
});

test("rejects credentials, malformed addresses, non-web schemes and filenames", () => {
  for (const value of [
    "", "https://user:pass@example.com", "me@example.com", "//example.com", "https:///example.com",
    "javascript:alert(1)", "file:///etc/hosts", "data:text/html,example.com", "ftp://example.com",
    "localhost:99999", "check.txt", "index.html", "main.ts", "README.md", "/home/user/file.pdf",
  ]) expect(parseWorkspaceUrl(value)).toBeUndefined();
});

test("ranks exact filenames, prefixes and partial names above folder matches", () => {
  const paths = ["/check.txt/data.csv", "recheck.txt", "/a/Check.txt.bak", "./docs/check.txt"];
  expect(searchWorkspaceFiles(paths, " CHECK.txt ")).toEqual([...paths].reverse());
  expect(searchWorkspaceFiles(paths, " ")).toEqual(paths);
});

test("preserves artifact keys when searching by a real cloud path", () => {
  const cwd = "/home/user/projects/云电脑 测试/";
  const paths = ["/check.txt", "报告/Check.txt", "/报告/图表.png"];
  expect(searchWorkspaceFiles(paths, cwd + "报告/Check.txt", cwd)).toEqual(["报告/Check.txt"]);
  expect(searchWorkspaceFiles(paths, "/check.txt", cwd)).toEqual(["/check.txt"]);
  expect(searchWorkspaceFiles(paths, "./报告/", cwd)).toEqual(paths.slice(1));
  expect(searchWorkspaceFiles(paths, "/home/user/projects/其他/check.txt", cwd)).toEqual([]);
});

test("Baidu loads inline when a network proxy prevents preflight", () => {
  for (const input of ["百度", "Baidu", "www.baidu.com", "https://www.baidu.com/"]) {
    expect(parseWorkspaceUrl(input)).toBe("https://www.baidu.com/");
  }
  expect(parseWorkspaceUrl("百度.md")).toBeUndefined();
  expect(canPreviewWebsite("www.baidu.com", null)).toBe(true);
  expect(canPreviewWebsite("example.com", undefined)).toBe(true);
  expect(canPreviewWebsite("github.com", null)).toBe(false);
  expect(canPreviewWebsite("github.com.example.org", null)).toBe(true);
  expect(canPreviewWebsite("example.com", false)).toBe(false);
});

test("search can use its own origin without granting storage to the workspace or other sites", () => {
  const local = "http://127.0.0.1:18367";
  expect(framePermissions(local + "/login", local)).toBe("allow-scripts");
  expect(framePermissions("https://www.baidu.com/", local)).toContain("allow-same-origin");
  for (const site of ["https://www.baidu.com.example.com", "http://www.baidu.com", "https://www.baidu.com:8000", "http://localhost:9000"]) {
    expect(framePermissions(site, local)).toBe("allow-scripts allow-forms");
  }
  expect(framePermissions("https://www.baidu.com/login", "https://www.baidu.com")).toBe("allow-scripts");
});

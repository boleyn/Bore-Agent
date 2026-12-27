import { expect, test } from "bun:test";
import { buildWorkspaceLocation, parseWorkspaceRoute } from "@shared/workspaceRoute";
import { availableDownload, cliBuilds, normalizedCode, type CliBuild } from "./cliAccess";

test("CLI sign-in enters devices without passing a project or code into the workspace", () => {
  expect(parseWorkspaceRoute("/account/devices?userCode=ABCDEFGH23#connect=secret", {
    userCode: "ABCDEFGH23", projectToken: "project", view: "chat",
  })).toEqual({ view: "devices" });
  expect(parseWorkspaceRoute("/devices")).toEqual({ view: "devices" });
  expect(buildWorkspaceLocation("/account/devices", { view: "projects" })).toEqual({
    href: { pathname: "/", query: { view: "projects" } }, as: "/projects",
  });
});

test("only ten unambiguous characters can be authorized, with optional separators", () => {
  expect(normalizedCode(" abcdE-fg 2 39 ")).toBe("ABCDEFG239");
  for (const value of ["", "ABCDE", "ABCDEF1234", "ABCDE0GH23", "ABCDIOGH23", "ABCDEFß23", "ABC/DEFG23"]) {
    expect(normalizedCode(value)).toBe("");
  }
});

test("CLI downloads check same-origin binaries with HEAD and never expose HTML errors as downloads", async () => {
  const { signal } = new AbortController();
  for (const build of Object.keys(cliBuilds) as CliBuild[]) {
    const path = build === "windows-amd64" ? "/downloads/bore-windows-amd64.exe" : "/downloads/bore-" + build;
    const probe = async (input: RequestInfo | URL, options?: RequestInit) => {
      expect(input).toBe(path);
      expect(options).toMatchObject({ method: "HEAD", redirect: "error", cache: "no-store", signal });
      return new Response(null, { headers: { "content-type": "application/octet-stream" } });
    };
    expect(await availableDownload(build, signal, probe as typeof fetch)).toBe(path);
  }
  expect(Object.keys(cliBuilds)).toHaveLength(5);
  for (const response of [
    new Response(null, { status: 404 }),
    new Response(null, { headers: { "content-type": "text/html" } }),
    new Response(null, { headers: { "content-length": "0" } }),
  ]) {
    const request = async () => response;
    await expect(availableDownload("linux-arm64", signal, request as typeof fetch)).rejects.toThrow();
  }
});

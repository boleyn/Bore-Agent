import { expect, test } from "bun:test";
import { nativeMethods, nativeOrigin } from "./hermes";

test("native gateway only accepts a fixed trusted origin", () => {
  expect(nativeOrigin("http://127.0.0.1:8642/")).toBe("http://127.0.0.1:8642");
  expect(nativeOrigin("https://agent.example.org")).toBe("https://agent.example.org");
  for (const url of ["http://example.org", "https://a:b@example.org", "https://example.org/v1",
    "https://example.org/?key=secret", "file:///tmp/run"]) {
    expect(() => nativeOrigin(url)).toThrow();
  }
});

test("native gateway limits methods for sessions, responses and run control", () => {
  expect(nativeMethods(["v1", "responses"])).toEqual(["POST"]);
  expect(nativeMethods(["v1", "responses", "resp_1"])).toEqual(["GET", "DELETE"]);
  expect(nativeMethods(["v1", "runs", "run_1", "events"])).toEqual(["GET"]);
  expect(nativeMethods(["v1", "runs", "run_1", "approval"])).toEqual(["POST"]);
  expect(nativeMethods(["api", "sessions", "test", "chat", "stream"])).toEqual(["POST"]);
  for (const id of ["..", ".", "a/b", "a?b", "%2e%2e", "a#b", ""]) {
    expect(nativeMethods(["v1", "responses", id])).toEqual([]);
  }
  expect(nativeMethods(["api", "config"])).toEqual([]);
});

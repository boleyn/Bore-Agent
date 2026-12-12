import { expect, test } from "bun:test";
import { userModelConnection } from "./modelConnection";

const profile = { id: "demo", protocol: "Google", baseUrl: "https://example.org/v1/", key: "example" };

test("user models take precedence only on the default and user channels", () => {
  expect(userModelConnection("demo", "", [profile])).toMatchObject({
    baseURL: "https://example.org/v1", protocol: "google", apiKey: "example",
  });
  expect(userModelConnection("demo", "system", [profile])).toBeUndefined();
  expect(() => userModelConnection("missing", "user", [profile])).toThrow();
});

test("invalid user credentials and URLs never fall back to system credentials", () => {
  for (const invalid of [{ key: "" }, { baseUrl: "file:///tmp" }, { baseUrl: "https://a:b@example.org" },
    { baseUrl: "https://example.org/?secret" }, { protocol: "unknown" }]) {
    expect(() => userModelConnection("demo", "user", [{ ...profile, ...invalid }])).toThrow();
  }
});

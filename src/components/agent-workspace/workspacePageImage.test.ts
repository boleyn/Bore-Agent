import { expect, test } from "bun:test";
import { pageImage, safePageImage } from "./workspacePageImage";

test("page images accept credential-free links and bounded base64 raster data", () => {
  for (const src of [
    "https://images.example.org/photo/@2x.jpg?size=300",
    "http://localhost:3000/图.png",
    "data:image/jpeg;base64,/9j/2Q==",
    "data:image/png;base64,iVBORw0KGgo=",
    "data:image/webp;base64,UklGRgAAAABXRUJQ",
  ]) expect(safePageImage(src)).toBe(true);
  for (const src of [
    undefined, 1, "//example.org", "https:///example.org/", "https://name:secret@example.org/",
    "https://@example.org", "file:///tmp/image.png", "javascript:alert(1)", "blob:https://example.org/1",
    "data:image/svg+xml;base64,AAAA", "data:text/html;base64,AAAA", "data:image/png;base64,abc",
    "data:image/png;base64,%20=", "data:image/png;base64," + "A".repeat(500_000),
  ]) expect(safePageImage(src)).toBe(false);
});

test("reject unsupported images and insufficient room for Markdown before decoding", async () => {
  await expect(pageImage(new File(["x"], "x.gif", { type: "image/gif" }), 5000)).rejects.toThrow("JPG");
  await expect(pageImage(new File(["x"], "x.png", { type: "image/png" }), 120)).rejects.toThrow("空间不足");
});

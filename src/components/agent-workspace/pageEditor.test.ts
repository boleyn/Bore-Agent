import { expect, test } from "bun:test";
import { MarkdownManager } from "@tiptap/markdown";
import { pageExtensions } from "./pageEditor";
import { templates } from "./pageTemplates";

const manager = new MarkdownManager({ extensions: pageExtensions });
const roundtrip = (body: string) => manager.serialize(manager.parse(body));

test("document templates restore editable task lists and table cells", () => {
  for (const name of ["待办事项清单", "项目跟踪表", "周报", "反馈跟踪表"]) {
    const { body } = templates.find(template => template.name === name)!;
    const saved = roundtrip(body);
    const restored = JSON.stringify(manager.parse(saved));
    expect(restored).toContain(name.endsWith("表") ? '"tableCell"' : '"taskItem"');
    expect(roundtrip(saved)).toBe(saved);
  }
});

test("saving preserves completion, headings and an inline picture", () => {
  const body = "## 工作记录\n\n- [x] 已完成\n- [ ] 待办\n\n![截图](data:image/png;base64,YWJj)";
  const saved = roundtrip(body);
  expect(saved).toContain("## 工作记录");
  expect(saved).toContain("[x] 已完成");
  expect(saved).toContain("[ ] 待办");
  expect(saved).toContain("![截图](data:image/png;base64,YWJj)");
});

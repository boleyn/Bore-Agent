import { StarterKit } from "@tiptap/starter-kit";
import { Markdown } from "@tiptap/markdown";
import { TableKit } from "@tiptap/extension-table";
import { TaskItem, TaskList } from "@tiptap/extension-list";
import { Image } from "@tiptap/extension-image";
import { safePageImage } from "./workspacePageImage";

// Keep the document interoperable with the existing Markdown library. Images
// can also come from pasted HTML and Markdown, not just the local file picker.
const PageImage = Image.extend({
  renderHTML({ HTMLAttributes: attrs }) {
    if (!safePageImage(attrs.src)) return ["span", String(attrs.alt || "图片")];
    return ["img", { src: attrs.src, alt: attrs.alt, title: attrs.title, referrerpolicy: "no-referrer" }];
  },
}).configure({ allowBase64: true });

export const pageExtensions = [
  StarterKit.configure({ link: { openOnClick: false }, underline: false }),
  TaskList, TaskItem.configure({ nested: true }),
  TableKit, PageImage,
  Markdown.configure({ markedOptions: { gfm: true, breaks: true } }),
];

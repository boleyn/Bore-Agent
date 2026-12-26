import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Avatar, Menu, MenuButton, MenuDivider, MenuGroup, MenuItem, MenuList, Portal, Spinner, useToast } from "@chakra-ui/react";
import { EditorContent, useEditor, useEditorState, type Editor } from "@tiptap/react";
import {
  Bold, CheckSquare, CloudUpload, CodeXml, Download, Ellipsis, FileText, Heading1, Heading2,
  Image as ImageIcon, Italic, List, ListOrdered, MessageSquare, Minus, Pilcrow, Quote, Save,
  SquarePlus, Table2, Type,
} from "lucide-react";
import { useAuth } from "@/contexts/AuthContext";
import { markdownFilename } from "@/types/library";
import type { PageDraft } from "./LibraryPageEditor";
import { pageExtensions } from "./pageEditor";
import { templates } from "./pageTemplates";
import { useWorkspacePage } from "./useWorkspacePage";
import { pageName } from "./workspacePageState";
import { pageImage } from "./workspacePageImage";
import styles from "./WorkspacePages.module.css";
import panel from "./WorkspacePanel.module.css";

type Props = {
  storageKey?: string;
  drafts?: Map<string, PageDraft>;
  active: boolean;
  onTitle: (title: string) => void;
  onAttach: (file: File) => void;
};
type DocumentState = ReturnType<typeof useWorkspacePage>;
const featured = ["待办事项清单", "项目跟踪表", "周报", "反馈跟踪表"];
const primary = featured.map(name => templates.find(template => template.name === name)!);
const others = templates.filter(template => !featured.includes(template.name) && !template.pageTitle);

function Templates({ choose }: { choose: (template: typeof templates[number]) => void }) {
  return <div className={styles.templates} role="group" aria-label="从模板开始">
    {primary.map(template => (
      <button key={template.name} type="button" onClick={() => choose(template)}>
        <template.icon color={template.color} size={15} strokeWidth={1.7} />{template.name}
      </button>
    ))}
    <Menu isLazy placement="bottom-start">
      <MenuButton type="button" aria-label="更多模板" title="更多模板"><Ellipsis size={16} /></MenuButton>
      <Portal><MenuList fontSize="14px" maxH="50vh" overflowY="auto">
        {others.map(template => <MenuItem key={template.name} icon={<template.icon color={template.color} size={16} />}
          onClick={() => choose(template)}>{template.name}</MenuItem>)}
      </MenuList></Portal>
    </Menu>
  </div>;
}

function PageMenu({ page }: { page: DocumentState }) {
  const { user } = useAuth();
  const name = user?.displayName || user?.username || "个人账号";
  const avatar = user?.avatar?.trim();
  return <Menu isLazy placement="bottom-end" onOpen={page.refreshPages}>
    <MenuButton type="button" className={styles.avatar} aria-label="我的页面" title={name + " · 我的页面"}>
      <Avatar name={name} src={avatar && !/^data:/i.test(avatar) ? avatar : undefined}
        boxSize="24px" fontSize="11px" bg="#e7e7e9" color="ink.primary" />
    </MenuButton>
    <Portal><MenuList minW="224px" maxW="min(330px, 90vw)" fontSize="14px" maxH="60vh" overflowY="auto">
      <MenuGroup title={name}>
        <MenuItem icon={<Save size={16} />} isDisabled={!page.dirty || page.saving} onClick={page.save}>
          {page.saving ? "正在保存…" : page.dirty ? "立即保存" : page.title || page.body ? "已保存到资料空间" : "编辑后自动保存"}
        </MenuItem>
      </MenuGroup>
      <MenuDivider />
      <MenuGroup title="我的页面">
        {page.pages.length ? page.pages.map(item => <MenuItem key={item.id} icon={<FileText size={16} />}
          onClick={() => page.openPage(item.id)}><span className={styles.truncate}>{item.name}</span></MenuItem>)
          : <MenuItem isDisabled>暂无已保存的页面</MenuItem>}
      </MenuGroup>
    </MenuList></Portal>
  </Menu>;
}

function Tools({ editor, pickImage, file, onAttach }: {
  editor: Editor; pickImage: () => void; file: () => File; onAttach: Props["onAttach"];
}) {
  const inTable = useEditorState({ editor, selector: ({ editor }) => editor.isActive("table") });
  const run = () => editor.chain().focus();
  function download() {
    const source = file();
    const link = document.createElement("a");
    link.href = URL.createObjectURL(source);
    link.download = source.name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
  return <div role="group" aria-label="页面工具栏" className={styles.tools}>
    <Menu isLazy placement="bottom-start">
      <MenuButton type="button" aria-label="文本样式" title="文本样式"><Type /></MenuButton>
      <Portal><MenuList minW="176px" fontSize="14px">
        <MenuItem icon={<Pilcrow />} onClick={() => run().setParagraph().run()}>正文</MenuItem>
        <MenuItem icon={<Heading1 />} onClick={() => run().toggleHeading({ level: 1 }).run()}>大标题</MenuItem>
        <MenuItem icon={<Heading2 />} onClick={() => run().toggleHeading({ level: 2 }).run()}>小标题</MenuItem>
        <MenuDivider />
        <MenuItem icon={<Bold />} onClick={() => run().toggleBold().run()}>加粗</MenuItem>
        <MenuItem icon={<Italic />} onClick={() => run().toggleItalic().run()}>斜体</MenuItem>
        <MenuItem icon={<List />} onClick={() => run().toggleBulletList().run()}>项目列表</MenuItem>
        <MenuItem icon={<ListOrdered />} onClick={() => run().toggleOrderedList().run()}>编号列表</MenuItem>
      </MenuList></Portal>
    </Menu>
    <button type="button" aria-label="插入图片" title="插入图片" onClick={pickImage}><ImageIcon /></button>
    {inTable ? <Menu isLazy placement="bottom-start">
      <MenuButton type="button" aria-label="编辑表格" title="编辑表格"><Table2 /></MenuButton>
      <Portal><MenuList minW="166px" fontSize="14px">
        <MenuItem onClick={() => run().addRowAfter().run()}>在下方插入行</MenuItem>
        <MenuItem onClick={() => run().addColumnAfter().run()}>在右侧插入列</MenuItem>
        <MenuDivider />
        <MenuItem onClick={() => run().deleteRow().run()}>删除当前行</MenuItem>
        <MenuItem onClick={() => run().deleteColumn().run()}>删除当前列</MenuItem>
        <MenuItem onClick={() => run().deleteTable().run()}>删除表格</MenuItem>
      </MenuList></Portal>
    </Menu> : <button type="button" title="插入表格" aria-label="插入表格"
      onClick={() => run().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run()}><Table2 /></button>}
    <Menu isLazy placement="bottom-start">
      <MenuButton type="button" aria-label="更多页面操作" title="更多页面操作"><SquarePlus /></MenuButton>
      <Portal><MenuList fontSize="14px" minW="190px">
        <MenuItem icon={<CheckSquare />} onClick={() => run().toggleTaskList().run()}>待办事项</MenuItem>
        <MenuItem icon={<Quote />} onClick={() => run().toggleBlockquote().run()}>引用</MenuItem>
        <MenuItem icon={<CodeXml />} onClick={() => run().toggleCodeBlock().run()}>代码块</MenuItem>
        <MenuItem icon={<Minus />} onClick={() => run().setHorizontalRule().run()}>分隔线</MenuItem>
        <MenuDivider />
        <MenuItem icon={<MessageSquare />} onClick={() => onAttach(file())}>添加到当前对话</MenuItem>
        <MenuItem icon={<Download />} onClick={download}>导出 Markdown</MenuItem>
      </MenuList></Portal>
    </Menu>
  </div>;
}

function DocumentEditor({ page, onAttach }: { page: DocumentState; onAttach: Props["onAttach"] }) {
  const toast = useToast();
  const picker = useRef<HTMLInputElement>(null);
  const [drag, setDrag] = useState(false);
  const editor = useEditor({
    extensions: pageExtensions,
    immediatelyRender: false,
    content: page.body,
    contentType: "markdown",
    editorProps: {
      attributes: { "aria-label": "页面正文", role: "textbox", "aria-multiline": "true", class: styles.body },
    },
    onUpdate: ({ editor }) => page.edit({ body: editor.getMarkdown() }),
  });
  const blank = !page.title && !page.body;
  function snapshot() {
    const name = pageName(page.title);
    return new File(["# " + name + "\n\n" + page.body], markdownFilename(name), { type: "text/markdown" });
  }
  async function insertImage(file?: File) {
    if (!editor || !file) return;
    try {
      const src = await pageImage(file, 500_000 - page.body.length);
      if (!editor.isDestroyed) editor.chain().focus().setImage({ src, alt: "图片" }).run();
    } catch (error) {
      toast({ status: "error", title: error instanceof Error ? error.message : "图片插入失败" });
    }
  }
  return <div className={styles.page} data-drag={drag || undefined}
    onDragOver={event => {
      if (!event.dataTransfer.types.includes("Files")) return;
      event.preventDefault();
      setDrag(true);
    }}
    onDragLeave={event => {
      if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) setDrag(false);
    }}
    onDropCapture={event => {
      if (!event.dataTransfer.files.length) return;
      event.preventDefault();
      event.stopPropagation();
      setDrag(false);
      void insertImage(event.dataTransfer.files[0]);
    }}
    onPasteCapture={event => {
      const file = event.clipboardData.files[0];
      if (!file?.type.startsWith("image/")) return;
      event.preventDefault();
      event.stopPropagation();
      void insertImage(file);
    }}>
    <input ref={picker} type="file" accept="image/jpeg,image/png,image/webp" hidden onChange={event => {
      void insertImage(event.target.files?.[0]);
      event.target.value = "";
    }} />
    <div className={styles.actions}>
      {editor && <Tools editor={editor} pickImage={() => picker.current?.click()} file={snapshot} onAttach={onAttach} />}
      <div className={styles.status} role="status">
        {page.saving ? "正在保存…" : page.dirty && !page.error ? "未保存" : ""}
      </div>
      <PageMenu page={page} />
    </div>
    <div className={styles.scroll}>
      <div className={styles.paper}>
        <input className={styles.title} aria-label="页面标题" placeholder="无标题页" value={page.title}
          maxLength={255} onChange={event => page.edit({ title: event.target.value })}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            event.preventDefault();
            editor?.commands.focus("start");
          }} />
        {blank && editor && <Templates choose={({ name, body }) => {
          editor.commands.setContent(body, { contentType: "markdown", emitUpdate: false });
          page.edit({ title: name, body: editor.getMarkdown() });
          editor.commands.focus("start");
        }} />}
        <EditorContent className={styles.editor} editor={editor} />
      </div>
    </div>
    {editor && (blank || drag) && <button className={panel.upload} type="button" aria-label="上传图片到页面"
      onClick={() => picker.current?.click()}>
      <span><CloudUpload size={23} /></span>{drag ? "松开以插入图片" : "拖拽至此上传"}
    </button>}
  </div>;
}

export default function WorkspacePages({ onTitle, onAttach, ...options }: Props) {
  const page = useWorkspacePage(options);
  const updateTitle = useEffectEvent(onTitle);
  useEffect(() => {
    if (page.ready) updateTitle(page.title);
  }, [page.ready, page.title]);
  return <>
    {page.ready ? <DocumentEditor page={page} key={page.documentKey} onAttach={onAttach} />
      : !page.error && <div className={styles.wait}><Spinner size="sm" label="正在读取页面" /></div>}
    {page.error && <div role="alert" className={styles.error}>{page.error}
      <button type="button" onClick={page.retry}>重试</button>
    </div>}
  </>;
}

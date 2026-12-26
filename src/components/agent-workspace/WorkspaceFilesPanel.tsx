import { workspaceDisplayPath } from "@features/chat/utils/workspacePaths";
import LibraryMarkdown from "./LibraryMarkdown";
import { ArtifactSection } from "../workspace/ArtifactSection";
import ArtifactShareDialog from "../workspace/ArtifactShareDialog";
import { ArtifactFileIcon, artifactFileType } from "../workspace/ArtifactFileIcon";
import { PreviewZoomMenu } from "../workspace/PreviewZoomMenu";
import type { FileViewerHandle, FileViewerProps } from "@file-viewer/react-full";
import ExtendedFilePreview from "../workspace/ExtendedFilePreview";
import FilePreviewPanel, { isSpreadsheetFile } from "../workspace/FilePreviewPanel";
import { Accordion, Box, Button, Flex, IconButton, Menu, MenuButton, MenuItem, MenuList, Text, useToast } from "@chakra-ui/react";
import { useCallback, useEffect, useRef, useState } from "react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import type { UploadedFileArtifact } from "@features/chat/types/fileArtifact";
import { buildDownloadUrl, downloadWorkspaceArtifact } from "@features/chat/services/files";
import { ArrowLeft, ChevronDown, ChevronRight, Download, History, Share2 } from "lucide-react";

type Props = {
  token: string;
  version?: string;
  conversationId?: string;
  sources: UploadedFileArtifact[];
  onSelectVersion: (version?: string) => void;
  files: Record<string, { code: string }>;
  selectedPath: string;
  onSelect: (path: string) => void;
  onShowList: () => void;
  onRequestRevision: (text: string) => void;
  cwd?: string;
};

export default function WorkspaceFilesPanel({ token, version, conversationId, sources, onSelectVersion, files, selectedPath, onSelect, onShowList, onRequestRevision, cwd }: Props) {
  const versionScope = JSON.stringify([token, selectedPath]);
  const [versionResult, setVersionResult] = useState<{
    scope: string;
    items?: { id: string; time?: string | Date }[];
  }>();
  const scopedVersionResult = versionResult?.scope === versionScope ? versionResult : undefined;
  const versionList = scopedVersionResult?.items;
  const versionError = Boolean(scopedVersionResult && !versionList);
  const selectedVersionIndex = versionList?.findIndex((entry) => entry.id === version) ?? -1;
  const selectedVersionLabel = versionList && selectedVersionIndex >= 0
    ? `版本 ${versionList.length - selectedVersionIndex}`
    : "历史版本";
  const versionRequest = useRef(0);
  const [sharingFile, setSharingFile] = useState<string>();
  const [revisionTarget, setRevisionTarget] = useState<string>();
  const [previewAttempt, setPreviewAttempt] = useState(0);
  const retryPreview = () => {
    setHistoricalResult(undefined);
    setPreviewAttempt((attempt) => attempt + 1);
  };
  const viewerHandle = useRef<FileViewerHandle | null>(null);
  const setViewerHandle = useCallback((viewer: FileViewerHandle | null) => { viewerHandle.current = viewer; }, []);
  const [documentZoom, setDocumentZoom] = useState<{ url: string; percent: number }>();
  const [spreadsheetZoom, setSpreadsheetZoom] = useState(100);
  const fullPath = (path: string) => workspaceDisplayPath(path, cwd);
  const paths = Object.keys(files).sort();
  const [historicalResult, setHistoricalResult] = useState<
    { url: string; content: string } | { url: string; error: true }
  >();
  const query = new URLSearchParams({ token, action: "view", path: selectedPath });
  if (version) query.set("version", version);
  const fileUrl = `/api/code?${query}`;
  const isSpreadsheet = isSpreadsheetFile(selectedPath);
  const showDocumentZoom = /\.doc[xm]$/i.test(selectedPath);
  const onDocumentStateChange = useCallback<NonNullable<FileViewerProps["onStateChange"]>>((state) => {
    const percent = state.zoom ? Math.round(state.zoom.scale * 100) : 100;
    setDocumentZoom((previous) => previous?.url === fileUrl && previous.percent === percent
      ? previous
      : { url: fileUrl, percent });
  }, [fileUrl]);
  const showMarkdown = /\.(md|markdown)$/i.test(selectedPath);
  const loadVersions = async () => {
    const request = ++versionRequest.current;
    if (versionError) setVersionResult(undefined);
    const query = new URLSearchParams({ token, action: "versions", path: selectedPath });
    try {
      const response = await fetch(`/api/code?${query}`, { headers: withAuthHeaders() });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      const { versions } = await response.json() as { versions: { id: string; time?: string }[] };
      if (request === versionRequest.current) setVersionResult({ scope: versionScope, items: versions });
    } catch {
      if (request === versionRequest.current) setVersionResult({ scope: versionScope });
    }
  };
  const historical = historicalResult?.url === fileUrl ? historicalResult : undefined;
  const historicalStatus = !historical ? "loading" : "error" in historical ? "error" : "ready";
  const selected = version
    ? { code: historical && "content" in historical ? historical.content : "" }
    : files[selectedPath];

  useEffect(() => {
    if (!version || !showMarkdown) return;
    const controller = new AbortController();
    void fetch(fileUrl, { headers: withAuthHeaders(), signal: controller.signal })
      .then((response) => {
        if (!response.ok) throw new Error("无法读取文件");
        return response.text();
      })
      .then((content) => {
        if (controller.signal.aborted) return;
        setHistoricalResult({ url: fileUrl, content });
      })
      .catch(() => { if (!controller.signal.aborted) setHistoricalResult({ url: fileUrl, error: true }); });
    return () => controller.abort();
  }, [fileUrl, showMarkdown, version, previewAttempt]);
  const toast = useToast();
  const [downloading, setDownloading] = useState(false);

  const download = async () => {
    if (!selected || downloading) return;
    setDownloading(true);
    try {
      await downloadWorkspaceArtifact(token, selectedPath, version);
    } catch {
      toast({ title: "无法下载文件，请稍后重试", status: "error" });
    } finally {
      setDownloading(false);
    }
  };

  return (
    <Flex direction="column" h="full" minH={0} bg="white" aria-label="工作成果">
      <Flex px={{ base: 2, md: 4 }} py={2} align="center" gap={1} borderBottom="1px solid" borderColor="gray.100">
        {selected ? <>
          <IconButton aria-label="返回工作成果列表" icon={<ArrowLeft size={20} />} size="sm" variant="ghost"
            onClick={onShowList} />
          <Menu>
          <MenuButton as={Button} variant="ghost" size="sm" rightIcon={<ChevronDown size={19} />}
            leftIcon={<ArtifactFileIcon name={selectedPath} compact />}
            minW={0} flex="1 1 auto" aria-label="选择工作成果" title={fullPath(selectedPath)}>
            <Text as="span" isTruncated>{selectedPath.split("/").pop() || "工作成果"}</Text>
            {version && <Text as="span" fontSize="xs" fontWeight="normal" color="gray.500" ml={2}>{selectedVersionLabel}</Text>}
          </MenuButton>
          <MenuList maxH="min(45vh, 320px)" overflowY="auto" maxW="min(84vw, 460px)">
            {paths.length ? paths.map((path) => (
              <MenuItem key={path} bg={!version && path === selectedPath ? "gray.100" : undefined}
                onClick={() => onSelect(path)} title={fullPath(path)} icon={<ArtifactFileIcon name={path} compact />}>
                <Text isTruncated>{fullPath(path)}</Text>
              </MenuItem>
            )) : <MenuItem isDisabled>暂无工作成果</MenuItem>}
          </MenuList>
          </Menu>
        </> : <Text flex={1} pl={2} fontSize="sm" fontWeight={600}>工作成果</Text>}
        {selected && (
          <Menu placement="bottom-end" onOpen={() => void loadVersions()}>
            <MenuButton as={IconButton} aria-label="版本历史" title={version ? `正在查看${selectedVersionLabel}` : "版本历史"}
              icon={<History size={21} />} size="sm" variant={version ? "solid" : "ghost"} />
            <MenuList maxH="min(50vh, 360px)" overflowY="auto" maxW="calc(100vw - 24px)">
              {files[selectedPath] && (
                <MenuItem onClick={() => onSelectVersion()} aria-current={version ? undefined : "true"} fontWeight={version ? "normal" : "semibold"}>
                  当前文件
                </MenuItem>
              )}
              {versionList?.map((entry, index) => (
                <MenuItem key={entry.id} aria-current={version === entry.id ? "true" : undefined} fontWeight={version === entry.id ? "semibold" : "normal"}
                  onClick={() => onSelectVersion(entry.id)}>
                  版本 {versionList.length - index}
                  {entry.time && <Text as="span" ml={3} fontSize="xs" color="gray.500">{new Date(entry.time).toLocaleString()}</Text>}
                </MenuItem>
              ))}
              {versionError ? <MenuItem onClick={() => void loadVersions()}>加载失败，重试</MenuItem>
                : !versionList ? <MenuItem isDisabled>正在加载版本…</MenuItem>
                : !versionList.length ? <MenuItem isDisabled>暂无历史版本</MenuItem> : null}
            </MenuList>
          </Menu>
        )}
        {selected && isSpreadsheet && !version && (
          <Button size="sm" variant="ghost" flexShrink={0} px={2} aria-pressed={revisionTarget === fileUrl}
            onClick={() => setRevisionTarget(revisionTarget === fileUrl ? undefined : fileUrl)}>
            请求修改
          </Button>
        )}
        {selected && isSpreadsheet && (
          <PreviewZoomMenu label="表格缩放" zoom={spreadsheetZoom} onChange={setSpreadsheetZoom} />
        )}
        {selected && showDocumentZoom && (
          <PreviewZoomMenu label="文档缩放" zoom={documentZoom?.url === fileUrl ? documentZoom.percent : 100}
            onChange={(zoom) => {
              void viewerHandle.current?.applyViewState({ scale: zoom / 100 }).catch(() => undefined);
            }} />
        )}
        {selected && (
          <IconButton aria-label="分享文件" title="分享文件" icon={<Share2 size={19} />}
            size="sm" variant="ghost" onClick={() => setSharingFile(fileUrl)} />
        )}
        {selected && (
          <IconButton aria-label="下载文件" title="下载文件" icon={<Download size={19} />}
            size="sm" variant="ghost" isLoading={downloading} onClick={() => void download()} />
        )}
      </Flex>
      <Box flex={1} minH={0} overflow="auto" p={showMarkdown ? 4 : 0}>
        {version && showMarkdown && historicalStatus !== "ready" ? (
          historicalStatus === "loading" ? <Text fontSize="sm">正在加载回复版本…</Text> : (
            <Flex direction="column" align="center" justify="center" h="full" gap={3} role="status">
              <Text fontSize="sm" color="gray.600">无法加载此文件</Text>
              <Button size="sm" variant="outline" onClick={retryPreview}>重试</Button>
            </Flex>
          )
        ) : selected && isSpreadsheet ? (
          <FilePreviewPanel key={`${fileUrl}:${previewAttempt}`} onRetry={retryPreview} spreadsheetZoom={spreadsheetZoom}
            onSelectSpreadsheetCell={revisionTarget === fileUrl
              ? (sheet, address) => {
                setRevisionTarget(undefined);
                onRequestRevision(`请修改文件「${fullPath(selectedPath)}」的工作表「${sheet}」中 ${address} ${address.includes(":") ? "单元格区域" : "单元格"}：`);
              }
              : undefined}
            localOnly version={version} token={token} activeFile={selectedPath} sourceCode={version ? "" : selected.code} />
        ) : selected && showMarkdown ? (
          <Box lineHeight="1.7"><LibraryMarkdown showImages>{selected.code}</LibraryMarkdown></Box>
        ) : selected ? (
          <ExtendedFilePreview key={`${fileUrl}:${previewAttempt}`} url={fileUrl}
            name={selectedPath.split("/").pop() || selectedPath} onRetry={retryPreview}
            viewerRef={showDocumentZoom ? setViewerHandle : undefined}
            onStateChange={showDocumentZoom ? onDocumentStateChange : undefined} />
        ) : (
          <Accordion allowMultiple defaultIndex={[0, 1]} px={4} py={3}>
            <ArtifactSection label="输出">
              {paths.length ? paths.map((path) => {
              const name = path.split("/").pop() || path;
              const dir = fullPath(path).split("/").slice(0, -1).join("/");
              return (
                <Flex as="button" type="button" key={path} align="center" textAlign="left" gap={3} px={2} py={2}
                  w="full" borderRadius="lg" title={fullPath(path)} _hover={{ bg: "gray.50" }}
                  onClick={() => onSelect(path)}>
                  <ArtifactFileIcon name={name} />
                  <Box flex={1} minW={0}>
                    <Text isTruncated fontSize="sm" fontWeight={500}>{name}</Text>
                    <Text fontSize="xs" color="gray.500" isTruncated>
                      {dir ? `${artifactFileType(name).label} · ${dir}` : artifactFileType(name).label}
                    </Text>
                  </Box>
                  <ChevronRight size={20} aria-hidden="true" />
                </Flex>
              );
            }) : <Text px={2} py={3} fontSize="sm" color="gray.500">暂无工作成果</Text>}
            </ArtifactSection>
            {sources.length > 0 && conversationId && (
              <ArtifactSection label="来源">
                {sources.map((file) => (
                  <Flex as="a" key={file.storagePath} href={buildDownloadUrl({ storagePath: file.storagePath!, token, chatId: conversationId })}
                    align="center" gap={3} px={2} py={2} borderRadius="lg" _hover={{ bg: "gray.50" }}
                    aria-label={`下载来源 ${file.name}`}>
                    <ArtifactFileIcon name={file.name} />
                    <Text flex={1} minW={0} fontSize="sm" isTruncated>{file.name}</Text>
                    <Download size={20} aria-hidden="true" />
                  </Flex>
                ))}
              </ArtifactSection>
            )}
          </Accordion>
        )}
      </Box>
      {sharingFile === fileUrl && selected && (
        <ArtifactShareDialog token={token} path={selectedPath} version={version} onClose={() => setSharingFile(undefined)} />
      )}
    </Flex>
  );
}

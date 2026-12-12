import React, { useMemo } from "react";
import { Streamdown, defaultRehypePlugins } from "streamdown";
import { code } from "@streamdown/code";
import { Box } from "@chakra-ui/react";
import type { Root } from "hast";
import { visit } from "unist-util-visit";
import { fetchWorkspaceArtifact } from "@features/chat/services/files";
import "katex/dist/katex.min.css";

type WorkspaceImage = { token: string; path: string; version?: string };

interface StreamdownMarkdownProps {
  source?: string;
  showAnimation?: boolean;
  onOpenWorkspaceFile?: (path: string) => boolean;
  resolveWorkspaceFile?: (source: string) => string | undefined;
  resolveWorkspaceImage?: (source: string) => WorkspaceImage | undefined;
}

const STREAMDOWN_PLUGINS = { code };

class MarkdownErrorBoundary extends React.Component<
  { fallbackText: string; children: React.ReactNode },
  { hasError: boolean }
> {
  constructor(props: { fallbackText: string; children: React.ReactNode }) {
    super(props);
    this.state = { hasError: false };
  }

  static getDerivedStateFromError() {
    return { hasError: true };
  }

  componentDidUpdate(prevProps: { fallbackText: string }) {
    if (this.state.hasError && prevProps.fallbackText !== this.props.fallbackText) {
      this.setState({ hasError: false });
    }
  }

  render() {
    if (this.state.hasError) {
      return (
        <Box whiteSpace="pre-wrap" wordBreak="break-word" fontSize="16px" lineHeight="1.75">
          {this.props.fallbackText}
        </Box>
      );
    }
    return this.props.children;
  }
}

function WorkspaceArtifactImage({ token, path, version, alt }: WorkspaceImage & { alt: string }) {
  const [src, setSrc] = React.useState("");
  const [failed, setFailed] = React.useState(false);
  React.useEffect(() => {
    const controller = new AbortController();
    let objectUrl: string | undefined;
    fetchWorkspaceArtifact(token, path, version, controller.signal)
      .then((blob) => {
        if (controller.signal.aborted) return;
        const extension = path.split(".").pop()?.toLowerCase();
        const imageType = `image/${extension === "jpg" ? "jpeg" : extension}`;
        if (blob.type !== imageType && blob.type !== "application/octet-stream") {
          setFailed(true);
          return;
        }
        objectUrl = URL.createObjectURL(blob.type === imageType ? blob : blob.slice(0, blob.size, imageType));
        setSrc(objectUrl);
      })
      .catch(() => {
        if (!controller.signal.aborted) setFailed(true);
      });
    return () => {
      controller.abort();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [token, path, version]);

  if (failed) return <span>{alt}（图片加载失败，可打开附件查看）</span>;
  return (
    <Box as="span" display="block" maxW="100%" w="256px" aspectRatio={src ? undefined : 1}>
      {src && <Box as="img" src={src} alt={alt} style={{ display: "block", maxWidth: "100%", height: "auto" }}
        onError={() => setFailed(true)} />}
    </Box>
  );
}

const StreamdownMarkdown: React.FC<StreamdownMarkdownProps> = ({
  source = "",
  showAnimation = false,
  onOpenWorkspaceFile,
  resolveWorkspaceImage,
  resolveWorkspaceFile,
}) => {
  const safeSource = typeof source === "string" ? source : String(source ?? "");
  const rehypePlugins = useMemo(() => resolveWorkspaceImage || resolveWorkspaceFile ? [
    defaultRehypePlugins?.raw,
    () => (tree: Root) => {
      visit(tree, "element", (node) => {
        if (!node.properties) return;
        const href = node.properties.href;
        if (node.tagName === "a" && typeof href === "string" && href.startsWith("sandbox:/")) {
          const path = href.slice("sandbox:".length);
          if (/^\/[^/\\]/.test(path) && !path.includes("\\") && resolveWorkspaceFile?.(path)) node.properties.href = path;
        }
        const src = node.properties.src;
        if (node.tagName !== "img" || typeof src !== "string" || !src.startsWith("sandbox:/")) return;
        const path = src.slice("sandbox:".length);
        if (resolveWorkspaceImage?.(path)) node.properties.src = path;
      });
    },
    defaultRehypePlugins?.sanitize,
    () => (tree: Root) => {
      visit(tree, "element", (node) => {
        if (!node.properties) return;
        const { src, alt, href } = node.properties;
        // A reply artifact opens in the authenticated preview, never as a browser URL.
        if (node.tagName === "a" && typeof href === "string" && onOpenWorkspaceFile &&
            !/^(?:[a-z][\w+.-]*:|\/\/|#)/i.test(href) && !href.includes("\\") &&
            resolveWorkspaceFile?.(href)) {
          node.tagName = "workspace-artifact-link";
          node.properties = { artifactSource: href };
          return;
        }
        if (node.tagName !== "img" || typeof src !== "string" || !resolveWorkspaceImage?.(src)) return;
        // Route known reply artifacts through the authenticated renderer before URL hardening.
        node.tagName = "workspace-artifact-image";
        node.properties = { artifactSource: src, alt };
      });
    },
    defaultRehypePlugins?.harden,
  ].filter((p): p is NonNullable<typeof p> => Boolean(p)) : undefined, [onOpenWorkspaceFile, resolveWorkspaceFile, resolveWorkspaceImage]);
  const components = useMemo(
    () => ({
      "workspace-artifact-link": ({ artifactSource, children }: Record<string, unknown>) => {
        const path = typeof artifactSource === "string" ? resolveWorkspaceFile?.(artifactSource) : undefined;
        if (!path || !onOpenWorkspaceFile) return <>{children as React.ReactNode}</>;
        return (
          <button type="button" className="text-blue-600 underline underline-offset-2 hover:text-blue-700"
            onClick={() => onOpenWorkspaceFile(path)}>
            {children as React.ReactNode}
          </button>
        );
      },
      "workspace-artifact-image": ({ artifactSource, alt }: Record<string, unknown>) => {
        const image = typeof artifactSource === "string" ? resolveWorkspaceImage?.(artifactSource) : undefined;
        return image
          ? <WorkspaceArtifactImage key={JSON.stringify(image)} {...image}
              alt={typeof alt === "string" && alt ? alt : image.path.split("/").pop() || "图片"} />
          : null;
      },
      a: ({ href, children, ...props }: React.AnchorHTMLAttributes<HTMLAnchorElement>) => {
        const cleanHref = typeof href === "string" ? href : "";
        const handleClick = (e: React.MouseEvent<HTMLAnchorElement>) => {
          if (
            onOpenWorkspaceFile &&
            cleanHref &&
            !/^(https?:|mailto:|tel:|#)/i.test(cleanHref)
          ) {
            if (onOpenWorkspaceFile(cleanHref)) {
              e.preventDefault();
            }
          }
        };
        return (
          <a
            href={cleanHref}
            onClick={handleClick}
            target={/^(https?:)/i.test(cleanHref) ? "_blank" : undefined}
            rel={/^(https?:)/i.test(cleanHref) ? "noreferrer noopener" : undefined}
            className="text-blue-600 underline underline-offset-2 hover:text-blue-700"
            {...props}
          >
            {children}
          </a>
        );
      },
    }),
    [onOpenWorkspaceFile, resolveWorkspaceFile, resolveWorkspaceImage],
  );

  return (
    <Box
      w="100%"
      minW={0}
      color="#0d0d0d"
      fontSize="16px"
      lineHeight="1.75"
      sx={{
        "& > *": {
          width: "100%",
        },
        "& [data-streamdown='code-block']": {
          width: "100%",
          borderRadius: "14px",
          border: "1px solid rgba(0, 0, 0, 0.04)",
          backgroundColor: "#f4f4f5",
          overflow: "hidden",
          margin: "10px 0",
        },
        "& [data-streamdown='code-block-header']": {
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          backgroundColor: "transparent",
          borderBottom: "none",
          padding: "10px 14px 4px",
          fontSize: "13px",
          fontWeight: 500,
          color: "#3f3f46",
        },
        "& [data-streamdown='code-block-header'] > :first-of-type": {
          display: "inline-flex",
          alignItems: "center",
          gap: "6px",
        },
        "& [data-streamdown='code-block-header'] > :first-of-type::before": {
          content: '"</>"',
          fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
          fontSize: "11.5px",
          fontWeight: 600,
          color: "#52525b",
        },
        "& [data-streamdown='code-block-body']": {
          backgroundColor: "transparent",
          border: "none",
          fontSize: "13.5px",
          lineHeight: 1.6,
          padding: "4px 14px 12px",
        },
        "& [data-streamdown='code-block-body'] pre": {
          margin: 0,
          padding: 0,
          backgroundColor: "transparent !important",
          overflowX: "auto",
          whiteSpace: "pre",
        },
        "& [data-streamdown='code-block-body'] code": {
          whiteSpace: "pre",
        },
        "& [data-streamdown='code-block-actions']": {
          border: "none",
          backgroundColor: "transparent",
          boxShadow: "none",
          padding: 0,
        },
        "& [data-streamdown='code-block-copy-button']": {
          border: "none",
          backgroundColor: "transparent",
          boxShadow: "none",
          color: "#52525b",
        },
        "& [data-streamdown='code-block-copy-button']:hover": {
          backgroundColor: "rgba(0, 0, 0, 0.06)",
          color: "#18181b",
        },
        "& p": { margin: "8px 0" },
        "& p:first-of-type": { marginTop: 0 },
        "& p:last-of-type": { marginBottom: 0 },
        "& ul, & ol": { paddingLeft: "20px", margin: "6px 0" },
        "& li": { margin: "3px 0" },
        "& code:not(pre code)": {
          backgroundColor: "#f4f4f5",
          padding: "2px 6px",
          borderRadius: "6px",
          fontSize: "0.88em",
          fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
        },
      }}
    >
      <MarkdownErrorBoundary fallbackText={safeSource}>
        <Streamdown
          className="w-full"
          plugins={STREAMDOWN_PLUGINS}
          rehypePlugins={rehypePlugins}
          shikiTheme={["github-light", "github-light"]}
          isAnimating={showAnimation}
          mode={showAnimation ? "streaming" : "static"}
          lineNumbers={false}
          tableMaxHeight={0}
          controls={{
            code: { copy: true, download: false },
            table: { copy: true, download: true, fullscreen: false },
            mermaid: false,
          }}
          components={components}
        >
          {safeSource}
        </Streamdown>
      </MarkdownErrorBoundary>
    </Box>
  );
};

export default React.memo(StreamdownMarkdown);

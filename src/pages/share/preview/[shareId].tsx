import { renderPage } from "@/shared/renderPage";
import LibraryConnectors from "@/components/agent-workspace/LibraryConnectors";
import Head from "next/head";
import { useRouter } from "next/router";
import { useEffect, useState } from "react";
import type { GetServerSideProps } from "next";
import { Box, Button, Flex } from "@chakra-ui/react";


export type SharePreviewPageProps = {
  previewPath: string;
  shareId: string;
  siteName: string;
  updatedAt: string;
  driveEnabled: boolean;
  signedIn: boolean;
  connectorStatus: string | null;
};

type SharePayload = {
  mode: "editable" | "preview";
  project: {
    name: string;
    updatedAt: string;
  };
};

const SharePreviewPage = ({
  shareId,
  previewPath,
  siteName: initialSiteName,
  updatedAt: initialUpdatedAt,
  driveEnabled,
  signedIn,
  connectorStatus,
}: SharePreviewPageProps) => {
  const router = useRouter();
  const [connectionsOpen, setConnectionsOpen] = useState(Boolean(connectorStatus));
  const [authorizationResult, setAuthorizationResult] = useState(connectorStatus);
  const [siteName, setSiteName] = useState(initialSiteName);
  const [updatedAt, setUpdatedAt] = useState(initialUpdatedAt);
  const [unavailable, setUnavailable] = useState("");

  function closeConnections() {
    setConnectionsOpen(false);
    setAuthorizationResult(null);
    if (router.query.libraryConnectors !== undefined) {
      const query = { ...router.query };
      delete query.libraryConnectors;
      void router.replace({ pathname: router.pathname, query, hash: window.location.hash }, undefined, {
        shallow: true,
        scroll: false,
      });
    }
  }

  useEffect(() => {
    if (unavailable) return;
    const controller = new AbortController();
    let loading = false;
    const timer = window.setInterval(async () => {
      if (loading) return;
      loading = true;
      try {
        const response = await fetch(`/api/share/${encodeURIComponent(shareId)}`, { signal: controller.signal });
        if (response.status === 401) {
          window.location.replace("/login?lastRoute=" + encodeURIComponent(previewPath));
          return;
        }
        if (response.status === 403 || response.status === 404) {
          setUnavailable(response.status === 403 ? "当前账号已无权查看此站点。" : "此站点的分享链接已失效。");
          return;
        }
        if (!response.ok) return;
        const payload = (await response.json()) as SharePayload;
        if (payload.mode !== "preview") return;
        if (payload.project.updatedAt !== updatedAt) {
          setUpdatedAt(payload.project.updatedAt);
        }
        if (payload.project.name && payload.project.name !== siteName) {
          setSiteName(payload.project.name);
        }
      } catch {
        // Keep the current site visible during a temporary network outage.
      } finally {
        loading = false;
      }
    }, 5000);

    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [shareId, previewPath, updatedAt, siteName, unavailable]);

  if (unavailable) {
    return (
      <Flex as="main" minH="100vh" align="center" justify="center">
        <Head>
          <title>站点无法访问</title>
        </Head>
        <Box role="alert">{unavailable}</Box>
      </Flex>
    );
  }

  const iframeSrc = `/api/sites/${encodeURIComponent(shareId)}/index.html?v=${encodeURIComponent(updatedAt)}`;

  return (
    <Flex direction="column" h="100vh" bg="white" overflow="hidden">
      <Head>
        <title>{siteName}</title>
      </Head>
      {driveEnabled && (
        <Flex justify="end" px={3} py={1} bg="gray.50" borderBottom="1px solid" borderColor="gray.100">
          <Button
            size="sm"
            variant="ghost"
            onClick={() =>
              signedIn
                ? setConnectionsOpen(true)
                : void router.push("/login?lastRoute=" + encodeURIComponent(previewPath))
            }
          >
            连接我的 Google Drive
          </Button>
        </Flex>
      )}
      {driveEnabled && signedIn && connectionsOpen && (
        <LibraryConnectors
          siteId={shareId}
          callbackStatus={authorizationResult || undefined}
          close={closeConnections}
        />
      )}
      <Box flex="1" minH="0" position="relative">
        <Box
          as="iframe"
          key={updatedAt}
          src={iframeSrc}
          title={siteName}
          sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals allow-downloads"
          display="block"
          border={0}
          w="full"
          h="full"
        />
      </Box>
    </Flex>
  );
};

export const getServerSideProps: GetServerSideProps<SharePreviewPageProps> = context => renderPage("preview", context);

export default function PublishedSite(props: SharePreviewPageProps) {
  return <SharePreviewPage key={props.shareId} {...props} />;
}

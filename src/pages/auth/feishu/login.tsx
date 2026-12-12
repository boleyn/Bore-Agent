import { useEffect } from "react";
import { useRouter } from "next/router";
import { Box, Flex, Spinner, Text, VStack } from "@chakra-ui/react";

const getLastRoute = (raw: string | null) => {
  if (!raw) return "/";
  return raw.includes("?lastRoute=") ? raw.split("?lastRoute=")[0] : raw;
};

const FeishuAutoLoginPage = () => {
  const router = useRouter();
  useEffect(() => {
    const rawLastRoute = typeof router.query.lastRoute === "string" ? router.query.lastRoute : "/";
    const lastRoute = getLastRoute(rawLastRoute);
    const ccRelay = typeof router.query.ccRelay === "string" ? router.query.ccRelay : "";
    if (!router.isReady) return;
    const relayPart = ccRelay ? `&ccRelay=${encodeURIComponent(ccRelay)}` : "";
    const target = `/api/auth/feishu/authorize?returnTo=${encodeURIComponent(lastRoute)}${relayPart}`;
    window.location.replace(target);
  }, [router]);

  return (
    <Flex minH="100vh" align="center" justify="center" bg="gray.50">
      <Box
        bg="white"
        borderRadius="2xl"
        p={8}
        boxShadow="lg"
        border="1px solid rgba(226,232,240,0.8)"
      >
        <VStack spacing={4}>
          <Spinner size="lg" color="blue.500" />
          <Text fontSize="md" color="gray.700">正在跳转飞书授权...</Text>
        </VStack>
      </Box>
    </Flex>
  );
};

export default FeishuAutoLoginPage;

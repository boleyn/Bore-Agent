import { useRouter } from "next/router";
import { useEffect, useRef } from "react";
import { Box, Button, Text } from "@chakra-ui/react";
import { useToast } from "@chakra-ui/react";
import { LoginPageTypeEnum } from "./constants";
import FormLayout from "./FormLayout";
import { motion } from "framer-motion";

const FEISHU_SDK_URL =
  "https://lf-package-cn.feishucdn.com/obj/feishu-static/lark/passport/qrcode/LarkSSOSDKWebQRCode-1.0.3.js";
const FEISHU_QR_SIZE = 340;

const getLastRoute = (raw: string | null) => {
  if (!raw) return "/";
  return raw.includes("?lastRoute=") ? raw.split("?lastRoute=")[0] : raw;
};

type FeishuFormProps = {
  setPageType: (pageType: LoginPageTypeEnum) => void;
  lastRoute: string;
};

const FeishuForm = ({ setPageType, lastRoute }: FeishuFormProps) => {
  const toast = useToast();
  const router = useRouter();
  const containerRef = useRef<HTMLDivElement>(null);
  const qrInstRef = useRef<any>(null);


  useEffect(() => {
    let disposed = false;
    let goto = "";

    const handleMessage = (e: MessageEvent) => {
      try {
        const inst = qrInstRef.current;
        if (inst?.matchOrigin && !inst.matchOrigin(e.origin)) return;
        if (inst?.matchData && !inst.matchData(e.data)) return;
        if (!inst?.matchOrigin || !inst?.matchData) {
          const isFeishu = /^https:\/\/(?:[a-z0-9-]+\.)*(?:feishu\.cn|larksuite\.com)$/.test(e.origin);
          if (!isFeishu) return;
        }

        const tmpCode = (e.data as any)?.tmp_code;
        if (!tmpCode) return;

        if (!goto) return;
        const destination = new URL(goto);
        destination.searchParams.set("tmp_code", tmpCode);
        window.location.assign(destination.href);
      } catch (error) {
        console.error("处理飞书登录消息失败:", error);
      }
    };

    const initFeishuLogin = () => {
      if (disposed || !containerRef.current) return;
      const QRLoginObj = (window as any).QRLogin({
        id: "feishu_login_container",
        goto,
        width: FEISHU_QR_SIZE,
        height: FEISHU_QR_SIZE,
        style: "border:none",
      });
      qrInstRef.current = QRLoginObj;
      setTimeout(() => {
        const root = containerRef.current;
        if (!root) return;
        const targets = root.querySelectorAll("iframe, img, canvas");
        targets.forEach((el) => {
          (el as HTMLElement).style.width = `${FEISHU_QR_SIZE}px`;
          (el as HTMLElement).style.height = `${FEISHU_QR_SIZE}px`;
        });
      }, 0);

      window.addEventListener("message", handleMessage);
    };

    const run = async () => {
      const params = new URLSearchParams({ format: "qr", returnTo: getLastRoute(lastRoute) });
      const response = await fetch("/api/auth/feishu/authorize?" + params, { cache: "no-store" });
      if (!response.ok) throw new Error("飞书配置不可用");
      goto = (await response.json()).url;
      if (disposed) return;

      if (typeof window !== "undefined" && !(window as any).QRLogin) {
        const script = document.createElement("script");
        script.src = FEISHU_SDK_URL;
        script.onload = () => initFeishuLogin();
        script.onerror = () => toast({ status: "error", title: "飞书登录加载失败" });
        document.head.appendChild(script);
      } else if ((window as any).QRLogin) {
        initFeishuLogin();
      }
    };

    void run().catch(() => {
      if (!disposed) toast({ status: "error", title: "飞书登录加载失败" });
    });

    return () => {
      disposed = true;
      if (typeof window !== "undefined") {
        window.removeEventListener("message", handleMessage);
      }
    };
  }, [lastRoute, toast]);

  return (
    <FormLayout setPageType={setPageType} pageType={LoginPageTypeEnum.feishu}>
      <motion.div initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} transition={{ duration: 0.28, ease: "easeOut" }}>
      <Box mt={4}>
        <Box w="full" textAlign="center" pt={2} fontWeight="600" color="myGray.700">
          使用飞书扫码，快速进入工作台
        </Box>
        <Text mt={1} textAlign="center" fontSize="mini" color="myGray.500">
          扫码后将自动完成身份验证并返回当前页面
        </Text>
        <Box mt={3} display="flex" justifyContent="center">
          <Button
            size="sm"
            variant="primary"
            onClick={() => {
              const safeLastRoute = getLastRoute(lastRoute);
              void router.push({ pathname: "/auth/feishu/login", query: { lastRoute: safeLastRoute } });
            }}
          >
            使用飞书登录
          </Button>
        </Box>
        <Box
          mt={3}
          p={1}
          borderRadius="12px"
          border="1px solid rgba(148,163,184,0.24)"
          bg="rgba(255,255,255,0.94)"
          display="flex"
          alignSelf="center"
          justifyContent="center"
        >
          <div
            ref={containerRef}
            id="feishu_login_container"
            style={{ width: `${FEISHU_QR_SIZE}px`, height: `${FEISHU_QR_SIZE}px` }}
          />
        </Box>
      </Box>
      </motion.div>
    </FormLayout>
  );
};

export default FeishuForm;

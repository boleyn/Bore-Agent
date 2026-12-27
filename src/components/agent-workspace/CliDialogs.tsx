import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Box, Button, Flex, FormControl, FormLabel, HStack, IconButton, Input, Select,
  Spinner, Text, VStack, useToast,
} from "@chakra-ui/react";
import { Check, Copy, Download, ShieldCheck, SquareTerminal } from "lucide-react";
import { AppDialog, AppSectionCard } from "../ui";
import {
  availableDownload, cliBuilds, defaultCliBuild, devicePost, loadAccess, normalizedCode,
  type CliAccess, type CliBuild, type CliSession,
} from "./cliAccess";

type CloseProps = { onClose: () => void };

function loginCommand() {
  return "bore login " + (typeof window === "undefined" ? "" : window.location.origin);
}

function Command({ value }: { value: string }) {
  const [copied, setCopied] = useState(false);
  const toast = useToast();
  return <HStack borderRadius="12px" bg="surface.sidebar" pl={3} pr={1} py={1.5}>
    <Text as="code" flex="1" minW={0} fontSize="13px" userSelect="all" overflowWrap="anywhere">{value}</Text>
    <IconButton type="button" variant="ghost" size="sm" aria-label={copied ? "已复制" : "复制命令"}
      icon={copied ? <Check size={16} /> : <Copy size={16} />}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(value);
          setCopied(true);
        } catch {
          toast({ status: "info", title: "请选中命令手动复制" });
        }
      }} />
  </HStack>;
}

export function DownloadCli({ onClose }: CloseProps) {
  const [target, setTarget] = useState<CliBuild | "">(() => defaultCliBuild(navigator.userAgent));
  const [url, setUrl] = useState("");
  const [failed, setFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    if (!target) return;
    const controller = new AbortController();
    void availableDownload(target, controller.signal).then(
      path => { if (!controller.signal.aborted) setUrl(path); },
      () => { if (!controller.signal.aborted) setFailed(true); },
    );
    return () => controller.abort();
  }, [target, retry]);

  const windows = target === "windows-amd64";
  return <AppDialog isOpen onClose={onClose} title="下载 Bore CLI" size="sm"
    subtitle="选择运行命令的电脑系统和芯片架构。"
    footer={<>
      <Button size="sm" variant="ghost" onClick={onClose}>关闭</Button>
      {url ? <Button as="a" download={windows ? "bore.exe" : "bore"} href={url} variant="primary" size="sm"
        leftIcon={<Download size={16} />}>下载 CLI</Button>
        : failed ? <Button size="sm" variant="outline" onClick={() => { setFailed(false); setRetry(n => n + 1); }}>重新检查</Button>
          : <Button size="sm" variant="primary" isDisabled isLoading={!!target}>下载 CLI</Button>}
    </>}>
    <VStack align="stretch" spacing={3} fontSize="sm">
      <Select aria-label="系统与架构" placeholder="选择系统与架构" value={target} onChange={e => {
        setUrl("");
        setFailed(false);
        setTarget(e.target.value as CliBuild | "");
      }}>
        {Object.entries(cliBuilds).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </Select>
      {failed ? <Text role="alert">当前版本暂不可用，请检查网络或联系管理员提供对应安装文件。</Text>
        : url ? <>
          <Text color="ink.secondary">{windows
            ? "把 bore.exe 放入 PATH 中的目录，或在文件所在目录用 PowerShell 运行 .\\bore.exe。"
            : "在下载目录运行 chmod +x bore，再将 bore 放入 PATH 中的目录，或直接用 ./bore 运行。"}</Text>
          <Command value={loginCommand()} />
          <Text color="ink.secondary">登录后可用 bore cloud 提问。使用 bore run 在本地运行时，需要单独配置模型。</Text>
        </> : target && <Text role="status" color="ink.secondary">正在检查下载文件…</Text>}
    </VStack>
  </AppDialog>;
}

function DownloadLink() {
  const [open, setOpen] = useState(false);
  return <>
    <Button type="button" variant="ghost" size="sm" color="ink.secondary" mr="auto"
      leftIcon={<Download size={16} />} onClick={() => setOpen(true)}>下载 CLI</Button>
    {open && createPortal(<DownloadCli onClose={() => setOpen(false)} />, document.body)}
  </>;
}

export function PairComputer({ onClose }: CloseProps) {
  const [link, setLink] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const linkRef = useRef<HTMLInputElement>(null);
  const toast = useToast();
  const generate = async () => {
    setBusy(true);
    setMessage("");
    try {
      const invite = await devicePost("/api/core/localDevice/invite", { action: "create" });
      if (invite) setLink(invite);
    } catch {
      setMessage("生成配对链接失败，请重试。");
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    if (!link) return;
    const timer = setTimeout(() => {
      setLink("");
      setMessage("配对链接已过期，请重新生成。");
    }, 600000);
    return () => clearTimeout(timer);
  }, [link]);

  return <AppDialog isOpen onClose={onClose} title="连接电脑" size="md"
    subtitle="让工作台连接本地电脑。仅在你信任的电脑上操作。"
    footer={<>
      <DownloadLink />
      <Button size="sm" variant="ghost" onClick={onClose}>{link ? "完成" : "取消"}</Button>
      {link ? <Button size="sm" variant="primary" onClick={async () => {
        try {
          await navigator.clipboard.writeText(link);
          toast({ title: "已复制配对链接", status: "success" });
        } catch {
          linkRef.current?.select();
          setMessage("请手动复制上方链接。");
        }
      }}>复制链接</Button> :
        <Button size="sm" variant="primary" isLoading={busy} onClick={generate}>生成配对链接</Button>}
    </>}>
    <VStack align="stretch" spacing={3} fontSize="sm">
      <Text>1. 在要连接的目录打开终端，运行以下命令。</Text>
      <Command value="bore connect ." />
      <Text>2. 将配对链接粘贴到终端，核对服务地址和账号后确认。保持命令运行，电脑上线后会出现在设备列表。</Text>
      {link && <Input ref={linkRef} aria-label="配对链接" value={link} isReadOnly fontSize="sm" onClick={e => e.currentTarget.select()} />}
      <Text color="ink.secondary">链接 10 分钟内有效，请勿转发。命令以当前系统用户身份执行，可能访问工作目录以外的文件和网络。</Text>
      {["127.0.0.1", "localhost", "[::1]"].includes(window.location.hostname) &&
        <Text color="ink.secondary">当前使用本机地址。跨设备连接时，请从两台电脑都能访问的地址打开工作台。</Text>}
      {message && <Text role="status">{message}</Text>}
    </VStack>
  </AppDialog>;
}

function SessionList({ sessions, onRevoke, busy }: {
  sessions: CliSession[];
  onRevoke: (id: string) => void;
  busy: string;
}) {
  const [confirm, setConfirm] = useState("");
  if (!sessions.length) return null;
  return <Box pt={4} borderTopWidth="1px" borderColor="stroke.light">
    <Text fontSize="14px" fontWeight="600" mb={1}>已授权的 CLI</Text>
    {sessions.map(session => <Flex key={session.id} py={2} align="center" gap={2}>
      <Box minW={0} flex="1">
        <Text isTruncated>{session.project}</Text>
        <Text color="ink.secondary" fontSize="13px">
          {session.pending ? "等待终端完成登录" :
            new Date(session.expiresAt * 1000).toLocaleString("zh-CN", { hour12: false }) + " 到期"}
        </Text>
      </Box>
      {confirm === session.id && <Button size="sm" variant="ghost" isDisabled={!!busy} onClick={() => setConfirm("")}>取消</Button>}
      <Button type="button" variant={confirm === session.id ? "danger" : "ghost"} size="sm"
        isDisabled={!!busy} isLoading={busy === session.id}
        onClick={() => confirm === session.id ? onRevoke(session.id) : setConfirm(session.id)}>
        {confirm === session.id ? "确认撤销" : "撤销"}
      </Button>
    </Flex>)}
  </Box>;
}

export function CliLogin({ onClose, account }: CloseProps & { account?: string }) {
  const [access, setAccess] = useState<CliAccess | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [code, setCode] = useState("");
  const [project, setProject] = useState("");
  const [approved, setApproved] = useState("");
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const codeRef = useRef<HTMLInputElement>(null);
  const toast = useToast();
  useEffect(() => {
    if (busy) return;
    const controller = new AbortController();
    let timer: number | undefined;
    const load = async () => {
      try {
        const data = await loadAccess(controller.signal);
        if (controller.signal.aborted) return;
        setAccess(data);
        setLoadFailed(false);
        if (data.sessions.some(session => session.pending)) timer = window.setTimeout(load, 3000);
      } catch {
        if (!controller.signal.aborted) setLoadFailed(true);
      }
    };
    void load();
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [refresh, busy]);

  const userCode = normalizedCode(code);
  const selected = access?.projects.find(p => p.token === project);
  const approve = async () => {
    if (!selected || !userCode || busy) return;
    setBusy("approve");
    setError("");
    try {
      await devicePost("/api/cli/approve", { userCode, projectToken: selected.token });
      setCode("");
      setApproved(selected.name);
      setAccess(null);
    } catch (err) {
      const status = err instanceof Error ? err.message : "";
      setError(status === "429" ? "尝试次数过多，请稍后再试。"
        : status === "403" ? "无法授权此项目，请检查项目权限。"
          : ["400", "404", "409", "410"].includes(status) ? "登录码无效、已使用或已过期，请重新运行 bore login。"
            : "登录授权失败，请检查网络和登录状态。");
    } finally {
      setBusy("");
    }
  };
  const revoke = async (id: string) => {
    if (busy) return;
    setBusy(id);
    try {
      await devicePost("/api/cli/revoke", { id });
      setApproved("");
      setProject("");
      setAccess(data => data && ({ ...data, sessions: data.sessions.filter(s => s.id !== id) }));
      toast({ status: "success", title: "已撤销 CLI 授权" });
    } catch {
      toast({ status: "error", title: "撤销失败，请重试" });
    } finally {
      setBusy("");
    }
  };
  const close = () => { if (!busy) onClose(); };

  return <AppDialog isOpen onClose={close} size="md" title={approved ? "CLI 已授权" : "CLI 登录"}
    subtitle={approved ? "请回到终端完成登录。" : (account ? "账号 " + account + " · " : "") + "仅授权一个云项目，有效期 7 天。"}
    initialFocusRef={codeRef}
    footer={<>
      <DownloadLink />
      <Button type="button" variant={approved ? "primary" : "ghost"} size="sm" isDisabled={!!busy} onClick={close}>{approved ? "完成" : "取消"}</Button>
      {!approved && <Button type="button" variant="primary" size="sm"
        isDisabled={!userCode || !selected || !!busy} isLoading={busy === "approve"} onClick={approve}>
        确认授权
      </Button>}
    </>}>
    <VStack align="stretch" spacing={{ base: 2.5, sm: 4 }} fontSize="sm">
      {approved ? <>
        <HStack><ShieldCheck size={19} /><Text>已授权访问「{approved}」。</Text></HStack>
        <Command value={'bore cloud "介绍这个项目"'} />
        <Text color="ink.secondary">运行 bore status 查看登录状态，运行 bore logout 退出。</Text>
      </> : <>
        <Box>
          <HStack mb={2}><SquareTerminal size={17} /><Text>在自己的终端中运行</Text></HStack>
          <Command value={loginCommand()} />
        </Box>
        <FormControl>
          <FormLabel fontSize="sm">终端登录码</FormLabel>
          <Input ref={codeRef} autoComplete="off" spellCheck={false} autoCapitalize="characters"
            fontFamily="mono" letterSpacing="0.15em" placeholder="XXXXX-XXXXX" maxLength={24} value={code}
            onChange={e => { setCode(e.target.value); setError(""); }} />
          <Text color="ink.secondary" mt={1.5} fontSize="13px">只输入自己终端显示的 10 位码，切勿使用他人发来的登录码。</Text>
          {!userCode && code.replace(/[ -]/g, "").length >= 10 &&
            <Text role="alert" fontSize="13px" color="red.500">请核对登录码。登录码不含数字 0、1 或字母 I、O。</Text>}
        </FormControl>
        {access && (access.projects.length ? <FormControl>
          <FormLabel fontSize="sm">授权云项目</FormLabel>
          <Select value={project} placeholder="选择你的云项目" onChange={e => { setProject(e.target.value); setError(""); }}>
            {access.projects.map(item => <option key={item.token} value={item.token}>{item.name}</option>)}
          </Select>
        </FormControl> : <Text role="status">还没有可授权的云项目。请先在工作台创建云电脑项目。</Text>)}
        <AppSectionCard>
          <Text>CLI 可在所选云项目中对话、读写文件和执行命令。此次登录不会共享你的本机。</Text>
        </AppSectionCard>
        {error && <Text role="alert" color="red.500">{error}</Text>}
      </>}
      {loadFailed ? <HStack justify="space-between">
        <Text role="alert">未能加载云项目和 CLI 授权。</Text>
        <Button size="sm" variant="outline" onClick={() => { setLoadFailed(false); setRefresh(n => n + 1); }}>重试</Button>
      </HStack> : !access ? <HStack><Spinner size="sm" /><Text role="status">正在加载云项目和授权…</Text></HStack> :
        <SessionList sessions={access.sessions} busy={busy} onRevoke={revoke} />}
    </VStack>
  </AppDialog>;
}

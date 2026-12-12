import { useInputsChanged } from "@/hooks/useInputsChanged";
import { sitePreviewPath } from "@/types/library";
import {
  Button, Flex, IconButton, FormControl, FormLabel, Input, Modal, ModalBody, ModalCloseButton,
  Menu, MenuButton, MenuList, MenuItemOption, MenuOptionGroup, ModalContent, ModalFooter, ModalHeader, ModalOverlay, Spinner, Text,
} from "@chakra-ui/react";
import { CircleHelp, CircleAlert, ChevronDown, Link2, LockKeyhole } from "lucide-react";
import { useEffect, useState } from "react";
import { withAuthHeaders } from "@features/auth/client/authClient";

type Member = { userId?: string; username: string; canEdit?: boolean };
type Share = { slug?:string; restricted?:boolean; id: string; filename: string; owner: string; livePage?: boolean; members: Member[] };

export default function ArtifactShareDialog({ token, path, version, libraryItemId, chatId, siteId, spaceId, displayName, page = false, onClose }: {
  token: string;
  path: string;
  version?: string;
  libraryItemId?: string;
  chatId?: string;
  siteId?: string;
  spaceId?: string;
  displayName?: string;
  page?: boolean;
  onClose: () => void;
}) {
  const fileOrPage = !siteId && !spaceId;
  const [share, setShare] = useState<Share>();
  const [username, setUsername] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [copied, setCopied] = useState(false);

  if (useInputsChanged(token, path, version,libraryItemId,chatId,siteId,spaceId,attempt)) {
    setShare(undefined);
    setError("");
    setCopied(false);
  }
  useEffect(() => {
    const controller = new AbortController();

    void fetch(spaceId ? "/api/library/space-share?id="+spaceId : siteId ? `/api/share/${siteId}/members` : "/api/artifact-share", {
      method: siteId || spaceId ? "GET" : "POST",
      headers: withAuthHeaders({ "Content-Type": "application/json" }),
      body: siteId || spaceId ? undefined : JSON.stringify({ token, path, version,libraryItemId,chatId,chatUpload:Boolean(chatId) }),
      signal: controller.signal,
    }).then(async (response) => {
      const data = await response.json().catch(() => null);
      if (!response.ok || !data) throw new Error(data?.error || "无法准备分享链接");
      if (!controller.signal.aborted) setShare(data);
    }).catch((reason) => {
      if (!controller.signal.aborted) setError(reason instanceof TypeError ? "连接失败，请检查网络后重试。" : reason.message || "无法准备分享链接");
    });
    return () => controller.abort();
  }, [token, path, version,libraryItemId,chatId,siteId,spaceId,attempt]);

  const updateMember = async (name: string, remove = false, canEdit?: boolean, userId?: string) => {
    if (!share || !name.trim() || busy) return;
    setBusy(true);
    setError("");
    try {
      const response = await fetch(spaceId ? "/api/library/space-share?id="+spaceId : siteId ? `/api/share/${siteId}/members` : `/api/artifact-share?id=${share.id}`, {
        method: "PATCH",
        headers: withAuthHeaders({ "Content-Type": "application/json" }),
        body: JSON.stringify({ username: name, remove, canEdit, userId }),
      });
      const data = await response.json().catch(() => null);
      if (!response.ok || !data) throw new Error(data?.error || "无法更新访问权限");
      setShare({ ...share, members: data.members });
      if (!remove && canEdit === undefined) {
        setUsername(current => current === name ? "" : current);
      }
    } catch (reason) {
      setError(reason instanceof TypeError ? "连接失败，请检查网络后重试。" : reason instanceof Error ? reason.message : "无法更新访问权限");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal isOpen onClose={() => {if (!busy) onClose();}} isCentered size="md">
      <ModalOverlay />
      <ModalContent borderWidth={fileOrPage ? 0 : undefined} mx={3} maxW={fileOrPage ? "512px" : undefined} minH={fileOrPage ? "376px" : undefined} borderRadius={fileOrPage ? "16px" : "20px"}>
        <ModalHeader display="flex" alignItems="center" gap={2} pr={10} overflowWrap="anywhere">{page ? `分享“${displayName || path.split("/").pop()}”` : `共享 ${displayName || path.split("/").pop()}`}
          {fileOrPage && <IconButton as="a" href="https://help.openai.com/en/articles/20001544" target="_blank" rel="noopener noreferrer" aria-label="了解更多关于共享数据管理的信息" icon={<CircleHelp size={16}/>} boxSize="32px" minW="32px" variant="ghost" borderRadius="full" flexShrink={0}/>}
        </ModalHeader>
        <ModalCloseButton {...(fileOrPage && {boxSize:"36px", top:"12px", right:"16px", borderRadius:"full"})} isDisabled={busy} aria-label={fileOrPage ? "关闭对话框" : "关闭分享对话框"} />
        <ModalBody pt={fileOrPage ? 0 : undefined}>
          {spaceId && <Text fontSize="sm" mb={3}>访问权限适用于此资料空间中的所有页面</Text>}
          {!share && !error && <Spinner size="sm" aria-label="正在准备分享" />}
          {share && <>
            <Flex as="form" gap={2} align="end" onSubmit={(event) => { event.preventDefault(); void updateMember(username); }}>
              <FormControl>
                {!fileOrPage && <FormLabel fontSize="sm">添加成员</FormLabel>}
                <Input {...(fileOrPage && {"aria-label":"添加成员", h:"36px", px:"14px", fontSize:"16px", borderRadius:"6px"})} placeholder={fileOrPage ? "添加成员" : spaceId ? "输入飞书邮箱或本地账号" : "输入账号名称"} title={spaceId ? "邮箱形式的本地用户名可写为「账号:用户名」" : undefined} size="sm" value={username} maxLength={100} onChange={(event) => setUsername(event.target.value)} />
              </FormControl>
              {(!fileOrPage || username.trim()) && <Button type="submit" size="sm" isDisabled={!username.trim() || busy}>邀请</Button>}
            </Flex>
            <Text mt={fileOrPage ? "28px" : 5} fontSize="sm" fontWeight="semibold">链接访问权限</Text>
            {siteId ? <select aria-label="站点链接访问权限" disabled={busy} value={share.restricted ? "invited" : "link"}
              onChange={async event=>{
                const restricted = event.target.value === "invited";
                setBusy(true);
                setError("");
                try {
                  const response = await fetch("/api/share/"+siteId+"/members",{method:"PATCH",headers:withAuthHeaders({"Content-Type":"application/json"}),body:JSON.stringify({restricted})});
                  if (!response.ok) throw new Error();
                  setShare(await response.json());
                } catch { setError("访问权限保存失败，请重试。"); }
                finally { setBusy(false); }
              }}><option value="invited">仅限受邀者</option><option value="link">拥有链接的人</option></select> : <Menu placement="bottom-start">
              <MenuButton as={Button} variant="ghost" size="sm" mt={fileOrPage ? "3px" : 1} {...(fileOrPage && {ms:"-10px", minW:"151px", h:"36px", borderRadius:"8px"})} leftIcon={<LockKeyhole size={15}/>}
                rightIcon={<ChevronDown size={14}/>}>仅限受邀者</MenuButton>
              <MenuList w={fileOrPage ? "min(420px, calc(100vw - 40px))" : undefined} minW={fileOrPage ? 0 : undefined}
                borderRadius={fileOrPage ? "20px" : "12px"} shadow="lg" p={fileOrPage ? "6px" : 1}>
                <MenuOptionGroup type="radio" value="invited"><MenuItemOption value="invited" minH={fileOrPage ? "44px" : undefined} py={fileOrPage ? 1 : undefined} borderRadius={fileOrPage ? "14px" : "8px"}>
                  <Text fontSize="sm" fontWeight="500">仅限受邀者</Text>
                  <Text fontSize="xs" color="gray.600">已有访问权限的用户可以使用此链接</Text>
                </MenuItemOption></MenuOptionGroup>
              </MenuList>
            </Menu>}
            <Text mt={4} fontSize="sm" fontWeight="semibold">谁有访问权限</Text>
            <Flex py={2} justify="space-between" fontSize="sm"><Text>{share.owner}</Text><Text color="gray.600">所有者</Text></Flex>
            {share.members.map((member) => (
              <Flex key={member.userId || member.username} align="center" justify="space-between" gap={3} fontSize="sm">
                <Text isTruncated>{member.username}</Text>
                {share.livePage && <FormControl w="auto" ml="auto"><select aria-label={member.username + " 的页面权限"} disabled={busy} value={member.canEdit ? "edit" : "view"}
                  onChange={e=>void updateMember(member.username,false,e.target.value==="edit",member.userId)}><option value="view">可查看</option><option value="edit">可编辑</option></select></FormControl>}
                <Button size="xs" variant="ghost" isDisabled={busy} aria-label={`移除 ${member.username}`}
                  onClick={() => void updateMember(member.username, true, undefined, member.userId)}>移除</Button>
              </Flex>
            ))}
          </>}
          {error && <Flex mt={3} p={3} gap={2} align="center" borderRadius="10px" bg="#faf5f2" color="#694332">
            <CircleAlert size={16} aria-hidden style={{flexShrink:0}}/>
            <Text role="alert" flex="1" fontSize="sm" overflowWrap="anywhere">{error}</Text>
            {!share && <Button size="xs" variant="outline" borderRadius="full" onClick={()=>setAttempt(value=>value+1)}>重试</Button>}
          </Flex>}
        </ModalBody>
        <ModalFooter {...(fileOrPage && {px:"20px", py:"16px", sx:{"& button":{height:"36px", minWidth:"60px"}, "& button:first-of-type:not(:last-child)":{minWidth:"112px"}}})} gap={2} justifyContent="space-between">
          {share && <Button size="sm" borderRadius="full" variant="outline" leftIcon={<Link2 size={15} />} onClick={async () => {
            try {
              await navigator.clipboard.writeText(new URL(spaceId ? "/share/space/"+spaceId : siteId ? sitePreviewPath(siteId,share.slug) : `/share/file/${share.id}`, window.location.origin).href);
              setCopied(true);
            } catch {
              setError("无法复制链接");
            }
          }}>{copied ? "已复制" : "复制链接"}</Button>}
          <Button size="sm" borderRadius="full" bg="#171717" color="white" _hover={{bg:"#333"}} isDisabled={busy} onClick={onClose}>完成</Button>
        </ModalFooter>
      </ModalContent>
    </Modal>
  );
}

import { useInputsChanged } from "@/hooks/useInputsChanged";
import { useMemo, useRef, useState, type ChangeEvent } from "react";
import { Avatar, Button, useToast } from "@chakra-ui/react";
import { Camera } from "lucide-react";
import styles from "./Settings.module.css";
import { withAuthHeaders } from "@features/auth/client/authClient";
import type { AuthUser } from "../../types/auth";


type AccountInfoPanelProps = {
  user: AuthUser | null;
  onSaved?: () => Promise<void> | void;
};

const DEFAULT_AVATAR = "/icons/defaultAvatar.svg";

function normalizeAvatar(value?: string) {
  const raw = (value || "").trim();
  if (!raw) return DEFAULT_AVATAR;
  if (/^data:image\//i.test(raw)) return DEFAULT_AVATAR;
  return raw;
}

export function AccountInfoPanel({ user, onSaved }: AccountInfoPanelProps) {
  const toast = useToast();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [displayName, setDisplayName] = useState(user?.displayName || user?.username || "");
  const [avatar, setAvatar] = useState(normalizeAvatar(user?.avatar));
  const [saving, setSaving] = useState(false);
  const [uploadingAvatar, setUploadingAvatar] = useState(false);

  if (useInputsChanged(user?.avatar, user?.displayName, user?.username)) {
    setDisplayName(user?.displayName || user?.username || "");
    setAvatar(normalizeAvatar(user?.avatar));
  }

  const username = user?.username || "";
  const hasChanged = useMemo(() => {
    const nextName = displayName.trim();
    const nextAvatar = normalizeAvatar(avatar);
    const currName = (user?.displayName || user?.username || "").trim();
    const currAvatar = normalizeAvatar(user?.avatar);
    return nextName !== currName || nextAvatar !== currAvatar;
  }, [avatar, displayName, user?.avatar, user?.displayName, user?.username]);

  const resetForm = () => {
    setDisplayName(user?.displayName || user?.username || "");
    setAvatar(normalizeAvatar(user?.avatar));
  };

  const handleSave = async () => {
    const name = displayName.trim();
    const avatarValue = normalizeAvatar(avatar);

    if (!name) {
      toast({ status: "warning", title: "名称不能为空", duration: 2000 });
      return;
    }

    setSaving(true);
    try {
      const res = await fetch("/api/auth/profile", {
        method: "PATCH",
        headers: { "Content-Type": "application/json", ...withAuthHeaders() },
        body: JSON.stringify({ displayName: name, avatar: avatarValue }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        toast({ status: "error", title: data.error || "保存失败", duration: 2500 });
        return;
      }
      await onSaved?.();
      toast({ status: "success", title: "资料已更新", duration: 1800 });
    } finally {
      setSaving(false);
    }
  };

  const handlePickAvatar = () => {
    fileInputRef.current?.click();
  };

  const handleFileChange = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;
    if (!file.type.startsWith("image/")) {
      toast({ status: "warning", title: "请选择图片文件", duration: 2000 });
      return;
    }
    if (file.size > 8 * 1024 * 1024) {
      toast({ status: "warning", title: "图片请控制在 8MB 以内", duration: 2000 });
      return;
    }

    setUploadingAvatar(true);
    try {
      const presignRes = await fetch("/api/auth/avatar/presign-upload", {
        method: "POST",
        headers: { "Content-Type": "application/json", ...withAuthHeaders() },
        body: JSON.stringify({
          filename: file.name,
          contentType: file.type || "application/octet-stream",
        }),
      });
      const presignPayload = await presignRes.json().catch(() => ({}));
      if (!presignRes.ok || !presignPayload?.url || !presignPayload?.publicUrl) {
        throw new Error(presignPayload?.error || "生成上传地址失败");
      }

      const uploadRes = await fetch(String(presignPayload.url), {
        method: "PUT",
        headers: presignPayload.headers || {},
        body: file,
      });
      if (!uploadRes.ok) {
        throw new Error("上传到对象存储失败");
      }
      setAvatar(String(presignPayload.publicUrl));
      toast({ status: "success", title: "头像已上传", duration: 1500 });
    } catch (error) {
      toast({
        status: "error",
        title: error instanceof Error ? error.message : "头像上传失败",
        duration: 2200,
      });
    } finally {
      setUploadingAvatar(false);
    }
  };

  return (
    <form onSubmit={event => {
      event.preventDefault();
      if (hasChanged && !saving && !uploadingAvatar) void handleSave();
    }}>
      <h2 className="text-xl font-semibold">个人资料</h2>
      <div className={styles.identity}>
        <button type="button" aria-label="更换头像" onClick={handlePickAvatar} disabled={uploadingAvatar || saving}>
          <Avatar boxSize="84px" bg="#e8e8eb" color="ink.primary"
            name={displayName || username} src={avatar === DEFAULT_AVATAR ? undefined : avatar} fontSize="32px"
            border="1px solid" borderColor="stroke.subtle" />
          <span className={styles.camera}><Camera size={19} /></span>
        </button>
        <p className={styles.hint}>{uploadingAvatar ? "上传中…" : "点击更换头像 · 最大 8 MB"}</p>
        <input ref={fileInputRef} type="file" accept="image/*" hidden onChange={handleFileChange} />
      </div>
      <div className={styles.group}>
        <label>显示名称<input value={displayName} onChange={event => setDisplayName(event.target.value)}
          maxLength={40} placeholder="输入显示名称" disabled={saving} /></label>
        <label>当前账号<input value={username} readOnly /></label>
      </div>
      {hasChanged && <div className={styles.actions}>
        <Button variant="ghost" onClick={resetForm} isDisabled={saving || uploadingAvatar}>撤销更改</Button>
        <Button type="submit" variant="primary" isLoading={saving} isDisabled={uploadingAvatar}>
          保存更改
        </Button>
      </div>}
    </form>
  );
}

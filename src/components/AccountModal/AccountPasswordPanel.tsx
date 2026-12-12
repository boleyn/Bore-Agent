import { useMemo, useState } from "react";
import { Button, useToast } from "@chakra-ui/react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import styles from "./Settings.module.css";

type AccountPasswordPanelProps = {
  onSuccess: () => void;
};

export function AccountPasswordPanel({ onSuccess }: AccountPasswordPanelProps) {
  const toast = useToast();
  const [oldPwd, setOldPwd] = useState("");
  const [newPwd, setNewPwd] = useState("");
  const [newPwd2, setNewPwd2] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const strength = useMemo(() => {
    if (!newPwd) return null;
    if (newPwd.length >= 12) return { label: "强", color: "#16a34a" };
    if (newPwd.length >= 8) return { label: "中", color: "#d97706" };
    return { label: "弱", color: "#dc2626" };
  }, [newPwd]);

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    if (!oldPwd || !newPwd || !newPwd2) {
      toast({ title: "请填写全部字段", status: "warning", duration: 2000 });
      return;
    }
    if (newPwd.length < 6) {
      toast({ title: "新密码至少 6 位", status: "warning", duration: 2000 });
      return;
    }
    if (newPwd !== newPwd2) {
      toast({ title: "两次新密码不一致", status: "warning", duration: 2000 });
      return;
    }

    setSubmitting(true);
    try {
      const res = await fetch("/api/auth/change-password", {
        method: "POST",
        headers: { "Content-Type": "application/json", ...withAuthHeaders() },
        body: JSON.stringify({ oldPassword: oldPwd, newPassword: newPwd }),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        toast({ title: data.error || "修改失败", status: "error", duration: 3000 });
        return;
      }
      onSuccess();
      setOldPwd("");
      setNewPwd("");
      setNewPwd2("");
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <form onSubmit={event => void handleSubmit(event)}>
      <h2 className="text-xl font-semibold">修改密码</h2>
      <p className={styles.hint} style={{ margin: "12px 0 24px" }}>至少 6 位，建议同时使用字母和数字。</p>
      <div className={styles.group}>
        <label>原密码<input autoComplete="current-password" type="password" placeholder="输入原密码"
          value={oldPwd} onChange={event => setOldPwd(event.target.value)} /></label>
        <label>新密码<input autoComplete="new-password" type="password" placeholder="至少 6 位"
          value={newPwd} onChange={event => setNewPwd(event.target.value)} /></label>
        <label>确认新密码<input autoComplete="new-password" type="password" placeholder="再次输入"
          value={newPwd2} onChange={event => setNewPwd2(event.target.value)} /></label>
      </div>
      <div aria-live="polite" className={styles.hint} style={{ marginTop: 12 }}>
        {newPwd && newPwd2 && newPwd !== newPwd2 ? "两次输入的密码不一致" :
          strength && <span style={{ color: strength.color }}>密码强度：{strength.label}</span>}
      </div>
      <div className={styles.actions}>
        <Button type="submit" variant="primary" isLoading={submitting}
          isDisabled={!oldPwd || newPwd.length < 6 || newPwd !== newPwd2}>保存新密码</Button>
      </div>
    </form>
  );
}

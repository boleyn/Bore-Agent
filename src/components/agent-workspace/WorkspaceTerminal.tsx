import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { useToast } from "@chakra-ui/react";
import { connectTerminal, savedTerminal, type TerminalUpdates, type TerminalTarget } from "./terminalSession";
import styles from "./WorkspacePanel.module.css";

type Props = TerminalTarget & {
  active: boolean;
  onTitle: (title: string) => void;
  onFilesUpdated?: (changes: Record<string, { code: string }>, removed: string[]) => void;
};

export default function WorkspaceTerminal({ token, tabId, deviceId, active, onTitle, onFilesUpdated }: Props) {
  const host = deviceId ? "本机" : "云电脑";
  const surface = useRef<HTMLDivElement>(null);
  const instance = useRef<Terminal | null>(null);
  const [attempt, setAttempt] = useState({ manual: false });
  const [status, setStatus] = useState<string | null>("连接中");
  const toast = useToast();
  const changed = useEffectEvent(({ files = {}, removed = [], warning }: TerminalUpdates) => {
    if (warning) toast({ title: warning, status: "warning" });
    if (removed.length || Object.keys(files).length) onFilesUpdated?.(files, removed);
  });
  const titleChanged = useEffectEvent((title: string) => {
    const label = title.trim().replace(/[\u202a-\u202e\u2066-\u2069]/g, "").slice(0, 100);
    if (label) onTitle(label);
  });

  useEffect(() => {
    const target = { token, tabId, deviceId };
    const element = surface.current!;
    const terminal = new Terminal({
      disableStdin: true,
      cursorBlink: true,
      cursorStyle: "bar",
      cursorWidth: 2,
      cursorInactiveStyle: "none",
      fontFamily: 'Menlo, "SFMono-Regular", Consolas, "Liberation Mono", monospace',
      fontSize: 14,
      lineHeight: 1.32,
      scrollback: 6000,
      scrollOnUserInput: true,
      macOptionIsMeta: true,
      theme: {
        background: "#ffffff", foreground: "#17181b", cursor: "#252629",
        selectionBackground: "#bedbff", selectionInactiveBackground: "#e2e4e8",
        black: "#1d1d1f", red: "#b5262c", green: "#237338", yellow: "#896500",
        blue: "#224cc5", magenta: "#8c399c", cyan: "#14687d", white: "#e1e1e2",
        brightBlack: "#66666b", brightRed: "#cf3637", brightGreen: "#258348",
        brightYellow: "#9c6400", brightBlue: "#0068db", brightMagenta: "#aa3498",
        brightCyan: "#05778b", brightWhite: "#ffffff",
      },
    });
    instance.current = terminal;
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(element);
    terminal.textarea?.setAttribute("aria-label", host + "终端输入");
    terminal.onTitleChange(title => titleChanged(title));
    let detach: (() => void) | undefined;
    const start = () => {
      if (element.clientWidth && element.clientHeight) {
        fit.fit();
      } else {
        // Restored background tabs need a live reader too. Preserve their
        // last size until xterm can measure the visible panel again.
        if (detach) return;
        const previous = savedTerminal(target);
        if (!previous) return;
        terminal.resize(previous.cols, previous.rows);
      }
      detach ??= connectTerminal(terminal, target, {
        ready: () => setStatus(null),
        recovering: () => setStatus("恢复中"),
        disconnected: setStatus,
        updated: changes => changed(changes),
      }, attempt.manual);
    };
    const observer = new ResizeObserver(start);
    observer.observe(element);
    const hide = () => detach?.();
    const show = (event: PageTransitionEvent) => {
      if (event.persisted) {
        setStatus("连接中");
        setAttempt({ manual: false });
      }
    };
    window.addEventListener("pagehide", hide);
    window.addEventListener("pageshow", show);
    return () => {
      window.removeEventListener("pagehide", hide);
      window.removeEventListener("pageshow", show);
      observer.disconnect();
      hide();
      instance.current = null;
      terminal.dispose();
    };
  }, [token, tabId, deviceId, host, attempt]);

  useEffect(() => {
    // A reconnect in the background must not steal a message being typed.
    if (!active || status || document.activeElement?.matches("textarea, input, [contenteditable=true]")) return;
    instance.current?.focus();
  }, [active, status]);

  return (
    <div className={styles.terminal} aria-label={host + "终端"} role="region"
      onKeyDown={event => event.stopPropagation()}
      onMouseDown={event => {
        if (!status && event.button === 0 && (event.target === event.currentTarget || event.target === surface.current)) {
          event.preventDefault();
          instance.current?.focus();
        }
      }}>
      <div ref={surface} className={styles.terminalSurface} />
      {status && <div role="status" className={styles.terminalStatus}>
        {status === "连接中" ? "正在连接" + host + "…"
          : status === "恢复中" ? "正在恢复" + host + "终端…"
          : <>
            {status}
            <button type="button" onClick={() => { setStatus("连接中"); setAttempt({ manual: true }); }}>
              {status === "终端会话已结束" ? "启动新会话" : "重新连接"}
            </button>
          </>}
      </div>}
    </div>
  );
}

import { Modal, ModalContent, ModalHeader, ModalOverlay } from "@chakra-ui/react";
import { Cloud, Copy, X } from "lucide-react";
import { useState } from "react";

const cloudPluginConfig = `{
  "mcpServers": {
    "clock": {
      "command": "python3",
      "args": ["-I", "-u", "/home/user/.config/bore/clock.py"]
    }
  }
}`;

const clockExample = `mkdir -p ~/.config/bore && (
set -C
cat > ~/.config/bore/clock.py <<'PY'
import datetime, json, sys

tool = {
    "name": "utc_now",
    "description": "Read the current UTC time",
    "inputSchema": {"type": "object", "properties": {}},
    "annotations": {"readOnlyHint": True}
}
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    reply = {"jsonrpc": "2.0", "id": request["id"]}
    method = request["method"]
    params = request.get("params", {})
    if method == "initialize":
        reply["result"] = {
            "protocolVersion": params["protocolVersion"],
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "clock", "version": "1.0"}
        }
    elif method == "tools/list":
        reply["result"] = {"tools": [tool]}
    elif method == "tools/call" and params.get("name") == "utc_now":
        now = datetime.datetime.now(datetime.timezone.utc)
        reply["result"] = {"content": [{"type": "text", "text": now.isoformat()}]}
    elif method == "ping":
        reply["result"] = {}
    else:
        reply["error"] = {"code": -32601, "message": "Unknown method"}
    print(json.dumps(reply), flush=True)
PY
)`;

export default function CloudPluginGuide() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" aria-haspopup="dialog" onClick={() => setOpen(true)}
        className="flex h-9 items-center gap-1.5 rounded-full border border-neutral-200 px-3.5 text-sm font-medium text-neutral-800 transition hover:bg-neutral-50">
        <Cloud size={17} aria-hidden="true" />云电脑插件
      </button>
      {open && (
        <Modal isOpen isCentered scrollBehavior="inside" onClose={() => setOpen(false)}>
          <ModalOverlay />
          <ModalContent mx={3} p={5} borderRadius="20px" w="calc(100% - 24px)" maxW="580px"
            maxH="calc(100dvh - 32px)" overflowY="auto">
            <div className="flex items-center justify-between gap-3">
              <ModalHeader as="h2" p={0} m={0} fontSize="lg">云电脑插件</ModalHeader>
              <button type="button" aria-label="关闭" onClick={() => setOpen(false)}
                className="rounded-lg p-1 text-neutral-500 hover:bg-neutral-100">
                <X size={17} />
              </button>
            </div>
            <div className="mt-2 space-y-5 text-sm leading-relaxed text-neutral-600">
              <p>云电脑按需启动本机程序，通过标准输入输出（stdio）调用工具。已有 HTTPS 地址的远程服务，请在「添加」中选择「添加自定义 MCP 服务器」。</p>
              <section className="space-y-2">
                <h3 className="font-semibold text-neutral-900">1. 准备 MCP 程序</h3>
                <p>在云电脑中安装你信任的程序。它会以你的账号权限运行。</p>
                <details>
                  <summary className="cursor-pointer font-medium text-neutral-800">试用只读时钟示例</summary>
                  <p className="my-2">在云电脑终端运行以下命令，用自带的 Python 创建 clock.py。已有同名文件时会停止。</p>
                  <PluginSnippet label="终端命令" value={clockExample} />
                </details>
              </section>
              <section className="space-y-2">
                <h3 className="font-semibold text-neutral-900">2. 在云电脑中编辑配置</h3>
                <PluginSnippet label="配置路径" value="~/.config/bore/mcp.json" />
                <p>首次使用请新建此文件。已有配置时，只需将新服务合并到 <code>mcpServers</code> 中。启动命令可填程序名或绝对路径。</p>
                <PluginSnippet label="JSON 示例" value={cloudPluginConfig} />
              </section>
              <section className="space-y-2">
                <h3 className="font-semibold text-neutral-900">3. 在主对话的执行模式中试用</h3>
                <p>服务名加上 <code>host-</code> 前缀即可指定工具集。例如，发消息让伯仁「用 search_tools 查找 host-clock 工具集，并查询当前 UTC 时间」。</p>
              </section>
            </div>
          </ModalContent>
        </Modal>
      )}
    </>
  );
}

function PluginSnippet({ label, value }: { label: string; value: string }) {
  const [status, setStatus] = useState("");
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value);
      setStatus("已复制");
    } catch {
      setStatus("请手动复制");
    }
  };
  return (
    <div className="rounded-xl bg-neutral-50 px-3 py-2 text-xs">
      <div className="mb-1 flex items-center justify-between">
        <span>{label}</span>
        <button type="button" aria-label={`复制${label}`} onClick={copy}
          className="flex items-center gap-1 rounded-md px-2 py-1 text-neutral-700 hover:bg-neutral-200/60">
          <Copy size={14} aria-hidden="true" /><span role="status">{status || "复制"}</span>
        </button>
      </div>
      <pre className="max-h-52 select-text overflow-auto leading-5 text-neutral-900"><code>{value}</code></pre>
    </div>
  );
}

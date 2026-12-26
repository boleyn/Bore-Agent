import type { McpServerConfig } from "@/agent/mcp";
import { isImportedMcpUrl } from "@/agent/mcp/importedTransport";
import fs from "fs";
import path from "path";
import type { PluginItem } from "@/types/plugin";

const DATA_DIR = process.env.AISTUDIO_CUSTOMIZATION_DIR?.trim() || path.join(process.cwd(), "data");
const PLUGINS_FILE = path.join(DATA_DIR, "plugins.json");

type StoredPlugin = PluginItem & { ownerId?: string };

function readCustomPlugins(): StoredPlugin[] {
  if (!fs.existsSync(PLUGINS_FILE)) return [];
  const entries: StoredPlugin[] = JSON.parse(fs.readFileSync(PLUGINS_FILE, "utf8"));
  return entries.filter((entry) => entry?.isCustom === true);
}

export function listImportedMcpConfigs(ownerId?: string): McpServerConfig[] {
  if (!ownerId) return [];
  return readCustomPlugins().filter((plugin) => plugin.ownerId === ownerId).flatMap((plugin): McpServerConfig[] => {
    if (!plugin.isCustom || plugin.kind !== "mcp" || !plugin.installed || !plugin.enabled) return [];
    const url = String(plugin.configValues?.endpointUrl || plugin.endpointUrl || "").trim();
    if (!isImportedMcpUrl(url)) return [];
    const token = String(plugin.configValues?.apiKey ?? "").trim();
    return [{
      name: plugin.id,
      displayName: plugin.name,
      transport: "http",
      url,
      userImported: true,
      ...(token ? { headers: { Authorization: /^Bearer /i.test(token) ? token : `Bearer ${token}` } } : {}),
    }];
  });
}

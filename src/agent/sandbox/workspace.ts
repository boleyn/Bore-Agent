import { decodeDataUrlToBuffer } from "./paths";
import {
  mkdir as fsMkdir,
  rm as fsRm,
  stat as fsStat,
  writeFile as fsWriteFile,
} from 'fs/promises'
import path from 'node:path'
type ProjectFilesInput = Record<string, { code?: string }>

function normalizeProjectFilePath(filePath: string): string {
  const normalized = filePath.replace(/\\/g, '/').trim()
  if (!normalized) return '/'
  return normalized.startsWith('/') ? normalized : `/${normalized}`
}

function toVirtualAbsoluteFilePath(projectRoot: string, filePath: string): string {
  const normalized = filePath.replace(/\\/g, '/').trim()
  if (!normalized) return projectRoot
  const relative = normalized.startsWith('/') ? normalized.slice(1) : normalized
  return path.resolve(projectRoot, relative)
}

function sanitizeWorkspaceKey(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return 'default'
  return trimmed.replace(/[^a-zA-Z0-9._-]+/g, '_').slice(0, 120) || 'default'
}

function isPathInsideRoot(targetPath: string, rootPath: string): boolean {
  const normalizedTarget = path.resolve(targetPath)
  const normalizedRoot = path.resolve(rootPath)
  return (
    normalizedTarget === normalizedRoot ||
    normalizedTarget.startsWith(`${normalizedRoot}${path.sep}`)
  )
}

async function ensureDir(dirPath: string): Promise<void> {
  await fsMkdir(dirPath, { recursive: true })
}

async function writeProjectFilesToWorkspace(
  workspaceRoot: string,
  projectFiles: ProjectFilesInput,
  options?: { overwrite?: boolean },
): Promise<void> {
  for (const [rawPath, file] of Object.entries(projectFiles || {})) {
    const normalizedPath = normalizeProjectFilePath(rawPath)
    const absolutePath = toVirtualAbsoluteFilePath(workspaceRoot, normalizedPath)
    if (!isPathInsideRoot(absolutePath, workspaceRoot)) continue
    if (!options?.overwrite) {
      try {
        const existing = await fsStat(absolutePath)
        if (existing.isFile()) {
          // Preserve latest sandbox/S3 state across turns; projectFiles are initial seed input.
          continue
        }
      } catch {
        // File does not exist yet; proceed to seed it.
      }
    }
    await ensureDir(path.dirname(absolutePath))
    const rawCode = typeof file?.code === 'string' ? file.code : ''
    const binary = decodeDataUrlToBuffer(rawCode)
    await fsWriteFile(absolutePath, binary ?? rawCode)
  }
}

type AgentSandboxWorkspace = {
  workspaceRoot: string
  projectRoot: string
  workspaceKey: string
}

export async function prepareAgentSandboxWorkspace(params: {
  baseCwd: string
  workspaceIdentity: string
  projectSubdir?: string
  projectFiles?: ProjectFilesInput
  runtimeFiles?: ProjectFilesInput
}): Promise<AgentSandboxWorkspace> {
  const workspaceKey = sanitizeWorkspaceKey(params.workspaceIdentity)
  const workspaceRoot = path.resolve(
    params.baseCwd,
    '.aistudio',
    'sandboxes',
    workspaceKey,
  )
  const safeSubdir = params.projectSubdir
    ? params.projectSubdir.replace(/^\/+|\/+$/g, '')
    : ''
  const projectRoot = safeSubdir
    ? path.resolve(workspaceRoot, safeSubdir)
    : workspaceRoot

  await ensureDir(workspaceRoot)
  if (projectRoot !== workspaceRoot) {
    await ensureDir(projectRoot)
  }

  // /workspace/<token> was produced by the pre-agent-sandbox cwd adapter. It
  // is a reserved runtime path and otherwise gets rehydrated from persisted
  // state after a user deletes it in the editor.
  await fsRm(path.join(workspaceRoot, 'workspace'), {
    recursive: true,
    force: true,
  })

  if (params.projectFiles && Object.keys(params.projectFiles).length > 0) {
    await writeProjectFilesToWorkspace(projectRoot, params.projectFiles)
  }

  // Runtime dependencies (for example repository-provided skills) must be
  // refreshed on every turn. They are mounted into the sandbox for tools and
  // command discovery, but are not user project state and must not enter S3.
  if (params.runtimeFiles && Object.keys(params.runtimeFiles).length > 0) {
    await writeProjectFilesToWorkspace(workspaceRoot, params.runtimeFiles, {
      overwrite: true,
    })
  }

  return { workspaceRoot, projectRoot, workspaceKey }
}

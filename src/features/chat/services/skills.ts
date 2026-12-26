import { httpGet, httpPost } from "./http";

export type SkillIssue = {
  code: string;
  message: string;
  location: string;
  name?: string;
};

export type SkillListItem = {
  name?: string;
  description?: string;
  location: string;
  relativeLocation: string;
  isLoadable: boolean;
  issues: SkillIssue[];
};

export type SkillListResponse = {
  scannedAt: string;
  rootDir: string;
  total: number;
  loadable: number;
  duplicateNames: Record<string, string[]>;
  skills: SkillListItem[];
};

export type SkillDetailResponse = {
  name: string;
  description: string;
  license?: string;
  compatibility?: string;
  metadata?: Record<string, string>;
  location: string;
  relativeLocation: string;
  baseDir: string;
  body: string;
  sampledFiles: string[];
};

export type SkillReloadResponse = {
  ok: boolean;
  scannedAt: string;
  total: number;
  loadable: number;
  duplicateNames: Record<string, string[]>;
};

export type ClawHubSort = "relevance" | "newest" | "updated" | "downloads" | "installs" | "stars" | "name";
export type ClawHubSortDir = "asc" | "desc";

export type ClawHubSkillItem = {
  slug: string;
  displayName: string;
  summary: string;
  ownerHandle: string;
  downloads: number;
  stars: number;
  createdAt: number;
  updatedAt: number;
  highlighted: boolean;
  suspicious: boolean;
};

export type ClawHubSkillsResponse = {
  ok: boolean;
  q: string;
  sort: ClawHubSort;
  dir: ClawHubSortDir;
  highlighted: boolean;
  nonSuspicious: boolean;
  offset: number;
  limit: number;
  total: number;
  hasMore: boolean;
  items: ClawHubSkillItem[];
};

export type ClawHubSkillDetailResponse = {
  ok: boolean;
  slug: string;
  displayName: string;
  summary: string;
  ownerHandle: string;
  ownerDisplayName: string;
  downloads: number;
  stars: number;
  versions: number;
  createdAt: number;
  updatedAt: number;
  highlighted: boolean;
  suspicious: boolean;
  latestVersion: {
    version: string;
    changelog: string;
    readmePath: string;
    readmeText: string;
    fileCount: number;
    files: string[];
    fileContents: Record<string, string>;
  };
};

export const listSkills = (projectToken?: string) =>
  httpGet<SkillListResponse>(
    `/agent/skills${
      projectToken && projectToken.trim()
        ? `?projectToken=${encodeURIComponent(projectToken.trim())}`
        : ""
    }`
  );
export const getSkillDetail = (name: string) =>
  httpGet<SkillDetailResponse>(`/agent/skills/${encodeURIComponent(name)}`);
export const reloadSkills = () => httpPost<SkillReloadResponse>("/agent/skills/reload");
export const listClawHubSkills = (params: {
  q?: string;
  sort?: ClawHubSort;
  dir?: ClawHubSortDir;
  highlighted?: boolean;
  nonSuspicious?: boolean;
  offset?: number;
  limit?: number;
}) => httpGet<ClawHubSkillsResponse>("/agent/skills/hub", params);

export const getClawHubSkillDetail = (slug: string) =>
  httpGet<ClawHubSkillDetailResponse>(`/agent/skills/hub/${encodeURIComponent(slug)}`);

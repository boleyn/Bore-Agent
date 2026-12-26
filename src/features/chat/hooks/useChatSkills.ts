import { useEffect, useMemo, useState } from "react";
import { listSkills } from "../services/skills";

const inferSkillOptionsFromFiles = (fileOptions?: string[]) =>
  Array.from(
    new Set(
      (fileOptions || [])
        .map((item) => item.replace(/\\/g, "/"))
        .map((item) => {
          const match =
            item.match(/(?:^|\/)skills\/([^/]+)\/SKILL\.md$/i) ||
            item.match(/(?:^|\/)\.aistudio\/skills\/([^/]+)\/SKILL\.md$/i);
          return match?.[1]?.trim() || "";
        })
        .filter(Boolean)
    )
  )
    .sort((a, b) => a.localeCompare(b))
    .map((name) => ({ name }));

const mergeSkillOptions = (
  inferred: Array<{ name: string; description?: string }>,
  remote: Array<{ name: string; description?: string }>
) => {
  const merged = new Map<string, { name: string; description?: string }>();
  for (const item of inferred) {
    if (!item.name) continue;
    merged.set(item.name.toLowerCase(), item);
  }
  for (const item of remote) {
    if (!item.name) continue;
    merged.set(item.name.toLowerCase(), item);
  }
  return Array.from(merged.values()).sort((a, b) => a.name.localeCompare(b.name));
};

export const useChatSkills = ({
  token,
  defaultSelectedSkill,
  hideSkillsManager,
  openSkillsSignal,
  skillsProjectToken,
  managedSkillsRevision,
  fileOptions,
}: {
  token: string;
  defaultSelectedSkill?: string;
  hideSkillsManager?: boolean;
  openSkillsSignal?: number;
  skillsProjectToken?: string;
  managedSkillsRevision?: number;
  fileOptions?: string[];
}) => {
  const [isSkillsOpen, setIsSkillsOpen] = useState(false);
  const [selectedSkills, setSelectedSkills] = useState<string[]>(
    defaultSelectedSkill ? [defaultSelectedSkill] : []
  );
  const [remoteOptions, setRemoteOptions] = useState<Array<{ name: string; description?: string }>>([]);

  const skillListRefreshKey = useMemo(
    () =>
      (fileOptions || [])
        .filter((item) => /\/SKILL\.md$/i.test(item))
        .sort((a, b) => a.localeCompare(b))
        .join("|"),
    [fileOptions]
  );

  const [lastOpen, setLastOpen] = useState<number>();
  if (!hideSkillsManager && openSkillsSignal && openSkillsSignal !== lastOpen) {
    setLastOpen(openSkillsSignal);
    setIsSkillsOpen(true);
  }

  const skillOptions = useMemo(() => mergeSkillOptions(
    [...inferSkillOptionsFromFiles(fileOptions), ...selectedSkills.map(name => ({ name }))],
    remoteOptions
  ), [fileOptions, selectedSkills, remoteOptions]);

  useEffect(() => {
    let active = true;
    const builtinToken = token.startsWith("skill-studio:") ? "" : token;
    const projectToken = (skillsProjectToken && skillsProjectToken.trim()) || "";
    const inferredSkillOptions = inferSkillOptionsFromFiles(fileOptions);
    const toVisible = (result: { skills?: Array<{ isLoadable?: boolean; name?: string; description?: string }> }) =>
      (result.skills || [])
        .filter((item) => typeof item.name === "string" && item.name.length > 0)
        .map((item) => ({
          name: item.name as string,
          description:
            item.isLoadable === false
              ? `${item.description || "技能可见，但当前环境标记为不可加载"}`
              : item.description,
        }));

    Promise.allSettled([
      // The runtime catalog already includes enabled account skills. Keep it
      // available if the project store is temporarily unavailable.
      listSkills(builtinToken).catch((error) => {
        if (!builtinToken) throw error;
        return listSkills();
      }).then(toVisible),
      projectToken && projectToken !== builtinToken ? listSkills(projectToken).then(toVisible) : Promise.resolve([] as Array<{ name: string; description?: string }>),
    ])
      .then((results) => {
        if (!active) return;
        const builtinSkills = results[0].status === "fulfilled" ? results[0].value : [];
        const projectSkills =
          results[1] && results[1].status === "fulfilled" ? results[1].value : [];
        const remote = [...builtinSkills, ...projectSkills];
        const next = mergeSkillOptions(inferredSkillOptions, remote);
        setRemoteOptions(remote);

        setSelectedSkills((prev) => {
          if (prev.length > 0) return prev;
          if (!defaultSelectedSkill) return prev;
          if (!next.some((item) => item.name === defaultSelectedSkill)) return prev;
          return [defaultSelectedSkill];
        });
      })
      .catch(() => {
        if (!active) return;
        setRemoteOptions([]);
      });
      
    return () => {
      active = false;
    };
  }, [
    defaultSelectedSkill,
    skillsProjectToken,
    token,
    skillListRefreshKey,
    managedSkillsRevision,
  ]);

  return {
    isSkillsOpen,
    setIsSkillsOpen,
    selectedSkills,
    setSelectedSkills,
    skillOptions,
  };
};

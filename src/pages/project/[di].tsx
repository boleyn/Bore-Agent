import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";
import AgentWorkspace from "../../components/AgentWorkspace";

type ProjectPageProps = {
  di: string;
  initialProject?: {
    token: string;
    name: string;
    files: Record<string, { code: string }>;
  } | null;
};

const ProjectPage = ({ di, initialProject }: ProjectPageProps) => {
  if (!di) return null;

  return (
    <AgentWorkspace
      key={di}
      initialProjectToken={di}
      initialProjectName={initialProject?.name}
      initialFiles={initialProject?.files || {}}
    />
  );
};

export const getServerSideProps: GetServerSideProps<ProjectPageProps> = context => renderPage("project", context);

export default ProjectPage;

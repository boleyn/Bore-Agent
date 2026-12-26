import type { GetServerSideProps } from "next";
import { getProjectOutputs } from "@server/projects/projectOutputs";
import { getProject } from "@server/projects/projectStorage";
import { getAuthUserFromRequest } from "@server/auth/ssr";

export const load: GetServerSideProps = async (context) => {
  const authUser = getAuthUserFromRequest(context.req);
  if (!authUser) {
    return {
      redirect: {
        destination: `/login?lastRoute=${encodeURIComponent(context.resolvedUrl)}`,
        permanent: false,
      },
    };
  }

  const di = typeof context.params?.di === "string" ? context.params.di : "";
  if (!di) return { notFound: true };

  const project = await getProject(di);
  if (!project) return { notFound: true };
  if (project.userId && project.userId !== authUser.sub) return { notFound: true };

  return {
    props: {
      di,
      initialProject: {
        token: project.token,
        name: project.name,
        files: await getProjectOutputs(project),
      },
    },
  };
};

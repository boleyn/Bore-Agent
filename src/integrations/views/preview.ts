import type { GetServerSideProps } from "next";
import { sitePreviewPath } from "@/types/library";
import { getMongoDb } from "@server/db/mongo";
import { getAuthUserFromRequest } from "@server/auth/ssr";
import { canViewRestrictedSite, getSiteSettings } from "@server/library/sites";
import { getProject } from "@server/projects/projectStorage";
import { recordSiteVisit } from "@server/shares/siteVisits";
import { getShareLink } from "@server/shares/shareStorage";
import { ensureStaticSiteBuilt } from "@server/shares/staticSiteBuilder";

export const load: GetServerSideProps = async (context) => {
  const shareId = typeof context.params?.shareId === "string" ? context.params.shareId : "";
  if (!shareId) {
    return { notFound: true };
  }

  const previewPath = sitePreviewPath(shareId, typeof context.params?.slug === "string" ? context.params.slug : undefined);
  const share = await getShareLink(shareId);
  if (!share || share.mode !== "preview") {
    return { notFound: true };
  }

  context.res.setHeader("Cache-Control", "private, no-store");
  const settings = await getSiteSettings(share.ownerUserId, share.projectToken);
  if (settings?.restricted) {
    const userId = getAuthUserFromRequest(context.req)?.sub;
    if (!userId) {
      return { redirect: { destination: "/login?lastRoute=" + encodeURIComponent(previewPath), permanent: false } };
    }
    if (!(await canViewRestrictedSite(share.ownerUserId, share.projectToken, userId))) {
      return { notFound: true };
    }
  }

  const project = await getProject(share.projectToken);
  if (!project) {
    return { notFound: true };
  }

  await ensureStaticSiteBuilt(shareId, project).catch(() => {
    console.warn("Static site pre-build failed for shareId:", shareId);
  });

  await recordSiteVisit(share, context.req.cookies.auth_token).catch(() => {
    console.warn("Could not record site preview visit");
  });

  return {
    props: {
      shareId,
      previewPath,
      siteName: settings?.name || project.name,
      updatedAt: project.updatedAt,
      driveEnabled: Boolean(
        await (await getMongoDb())
          .collection("site_plugins")
          .findOne({ owner: share.ownerUserId, projectToken: share.projectToken, id: "google-drive" }, { projection: { _id: 1 } }),
      ),
      signedIn: Boolean(getAuthUserFromRequest(context.req)?.sub),
      connectorStatus: typeof context.query.libraryConnectors === "string" ? context.query.libraryConnectors : null,
    },
  };
};

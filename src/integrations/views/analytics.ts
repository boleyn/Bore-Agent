import type { GetServerSideProps } from "next";
import { sitePreviewPath } from "@/types/library";
import { getAuthUserFromRequest } from "@server/auth/ssr";
import { getMongoDb } from "@server/db/mongo";
import { getSiteSettings } from "@server/library/sites";
import { getProject } from "@server/projects/projectStorage";
import { siteReportDates } from "@server/shares/siteVisits";
import { getShareLink } from "@server/shares/shareStorage";

export const load: GetServerSideProps = async context => {
  const user = getAuthUserFromRequest(context.req);
  if (!user) return {redirect:{destination:"/login?lastRoute="+encodeURIComponent(context.resolvedUrl),permanent:false}};
  const shareId = String(context.params?.shareId || "");
  const share = await getShareLink(shareId);
  if (!share || share.mode !== "preview" || share.ownerUserId !== user.sub) return {notFound:true};
  const [project, settings] = await Promise.all([
    getProject(share.projectToken),
    getSiteSettings(share.ownerUserId, share.projectToken),
  ]);
  if (!project || project.userId !== user.sub) return {notFound:true};
  context.res.setHeader("Cache-Control","private, no-store");
  const days = context.query.days === "7" ? 7 : 30;
  const dates = siteReportDates(days);
  const db = await getMongoDb();
  const [requestTotal] = await db.collection("site_daily_requests").aggregate<{count:number}>([
    {$match:{projectToken:share.projectToken,day:{$gte:dates[0],$lte:dates[days-1]}}},
    {$group:{_id:null,count:{$sum:"$requests"}}},
  ]).toArray();
  const [report] = await db.collection("site_daily_visits").aggregate([
    {$match:{projectToken:share.projectToken,day:{$gte:dates[0],$lte:dates[days-1]}}},
    {$facet:{
      daily:[{$group:{_id:"$day",views:{$sum:"$views"},visitors:{$sum:{$cond:["$viewer",1,0]}}}}],
      distinct:[{$match:{viewer:{$type:"string"}}},{$group:{_id:"$viewer"}},{$count:"count"}],
    }},
  ]).toArray();
  const daily = dates.map(day => {
    const row = report?.daily.find((entry:{_id:string}) => entry._id === day);
    return {day,visitors:Number(row?.visitors || 0),views:Number(row?.views || 0)};
  });
  return {props:{shareId,editUrl:"/project/"+encodeURIComponent(share.projectToken),previewPath:sitePreviewPath(shareId, settings?.siteSlug),name:settings?.name || project.name,days,daily,requests:requestTotal?.count || 0,visitors:report?.distinct[0]?.count || 0,views:daily.reduce((sum,row)=>sum+row.views,0)}};
};

import { getMongoDb } from "@server/db/mongo";
import { verifyAuthToken } from "@server/auth/jwt";
import type { ShareLinkData } from "./shareStorage";

export async function recordSiteRequest(share: ShareLinkData) {
  const day = new Date().toISOString().slice(0,10);
  const db = await getMongoDb();
  await db.collection<{_id:string;projectToken:string;day:string;requests:number}>("site_daily_requests").updateOne(
    {_id:JSON.stringify([share.projectToken,day])},
    {$setOnInsert:{projectToken:share.projectToken,day},$inc:{requests:1}},
    {upsert:true},
  );
}

export async function recordSiteVisit(share: ShareLinkData, cookie?: string) {
  await recordSiteRequest(share);
  let viewer: string | null = null;
  if (cookie) {
    try { viewer = verifyAuthToken(cookie).sub || null; } catch { /* An expired session views a public site anonymously. */ }
  }
  if (viewer === share.ownerUserId) return;
  const db = await getMongoDb();
  const day = new Date().toISOString().slice(0, 10);
  await db.collection<{_id:string;projectToken:string;day:string;views:number;viewer:string|null}>("site_daily_visits").updateOne(
    { _id: JSON.stringify([share.projectToken, day, viewer]) },
    { $setOnInsert: {projectToken:share.projectToken, day, viewer}, $inc: {views:1} },
    { upsert:true },
  );
}

export function siteReportDates(days: number) {
  const now = Date.now();
  return Array.from({length:days}, (_, index) =>
    new Date(now - (days - 1 - index) * 86400000).toISOString().slice(0,10));
}

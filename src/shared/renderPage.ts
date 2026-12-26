import type { GetServerSidePropsContext, GetServerSidePropsResult } from "next";

// Only called from getServerSideProps. The renderer has no data-store credentials.
export async function renderPage<P>(name: string, context: GetServerSidePropsContext): Promise<GetServerSidePropsResult<P>> {
  const { req, res, resolvedUrl, params, query } = context;
  res.setHeader("Cache-Control", "private, no-store");
  const response = await fetch("http://127.0.0.1:8093/view/" + name, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-bore-page": process.env.BORE_VIEW_TOKEN || "",
      cookie: req.headers.cookie || "",
    },
    body: JSON.stringify({ resolvedUrl, params, query, host: req.headers.host }),
    cache: "no-store",
  });
  if (!response.ok) throw new Error("页面数据加载失败 (" + response.status + ")");
  return response.json();
}

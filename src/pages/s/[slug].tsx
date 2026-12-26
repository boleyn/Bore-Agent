import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";
import Preview, { type SharePreviewPageProps } from "../share/preview/[shareId]";

export const getServerSideProps: GetServerSideProps<SharePreviewPageProps> = context => renderPage("slug", context);

export default Preview;

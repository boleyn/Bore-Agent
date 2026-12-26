import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";
export default function ModelUsagePage() {
  return null;
}

export const getServerSideProps: GetServerSideProps = context => renderPage("usage", context);

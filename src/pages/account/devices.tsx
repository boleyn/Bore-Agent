import type { GetServerSideProps } from "next";
import { renderPage } from "@/shared/renderPage";

export { default } from "../index";

// CLI login starts with an empty form. Do not round-trip supplied query
// parameters through the sign-in redirect, including codes and project IDs.
export const getServerSideProps: GetServerSideProps = context =>
  renderPage("home", { ...context, resolvedUrl: "/account/devices", query: {} });

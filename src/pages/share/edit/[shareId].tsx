import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";


type ShareEditPageProps = Record<string, never>;

const ShareEditPage = () => {
  return null;
};

export const getServerSideProps: GetServerSideProps<ShareEditPageProps> = context => renderPage("edit", context);

export default ShareEditPage;

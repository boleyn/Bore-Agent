import { renderPage } from "@/shared/renderPage";
import type { GetServerSideProps } from "next";
import AgentWorkspace from "../components/AgentWorkspace";

const HomePage = () => {
  return <AgentWorkspace />;
};

export default HomePage;

export const getServerSideProps: GetServerSideProps = context => renderPage("home", context);

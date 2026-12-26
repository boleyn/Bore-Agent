import { build, context } from "esbuild";
import { globSync } from "node:fs";

const routes = globSync("src/integrations/routes/**/*.ts").sort();
const views = globSync("src/integrations/views/*.ts").sort();
const routePath = path => path.replace("src/integrations/routes", "/api").replace(/(\/index)?\.ts$/, "");
const config = {
  stdin: {
    contents: [
      'import { serve } from "./src/integrations/runtime";',
      ...routes.map((file, i) => 'import * as route' + i + ' from "./' + file + '";'),
      ...views.map((file, i) => 'import { load as view' + i + ' } from "./' + file + '";'),
      "serve([",
      ...routes.map((file, i) => '["' + routePath(file) + '", route' + i + "],"),
      "], {",
      ...views.map((file, i) => file.split("/").pop().slice(0, -3) + ": view" + i + ","),
      "});",
    ].join("\n"),
    resolveDir: process.cwd(),
    loader: "ts",
  },
  outfile: "dist/integrations.cjs",
  bundle: true,
  platform: "node",
  format: "cjs",
  target: "node24",
  packages: "external",
  tsconfig: "tsconfig.json",
  loader: { ".txt": "text" },
};
if (process.argv.includes("--watch")) {
  const watch = await context(config);
  await watch.watch();
} else {
  await build(config);
}

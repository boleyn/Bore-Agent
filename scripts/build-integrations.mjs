import { build, context } from "esbuild";

const config = {
  entryPoints: ["src/integrations/runtime.ts"],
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

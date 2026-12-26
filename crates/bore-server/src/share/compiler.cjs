// One-shot stdin adapter for the esbuild plugin API. No listener, project
// scripts, filesystem writes, package installs, credentials or network fetches.
const esbuild = require("esbuild");
const path = require("node:path");
const { entry, files, dependencies } = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
const imports = Object.create(null);
const loaders = { tsx: "tsx", ts: "ts", jsx: "jsx", js: "jsx", mjs: "jsx", cjs: "jsx", css: "css", json: "json" };
const extensions = ["", ...Object.keys(loaders).map(ext => "." + ext), "/index.tsx", "/index.ts", "/index.jsx", "/index.js"];

const plugin = {
  name: "workspace",
  setup(build) {
    build.onResolve({ filter: /.*/ }, async args => {
      if (args.kind === "entry-point") return { path: entry, namespace: "workspace" };
      if (args.namespace !== "workspace") return;
      const name = args.path;
      if (name.startsWith(".") || name.startsWith("/")) {
        const base = path.posix.resolve("/", path.posix.dirname(args.importer), name);
        for (const ext of extensions) {
          if (Object.hasOwn(files, base + ext)) return { path: base + ext, namespace: "workspace" };
        }
        return { errors: [{ text: 'Cannot resolve "' + name + '" in project workspace.' }] };
      }
      if (/^(?:https?:|data:)/i.test(name)) return { path: name, external: true };
      if (!/^(?:@[\w.-]+\/)?[\w-][\w.-]*(?:\/[\w@.-]+)*$/.test(name) || name.split("/").some(part => part === ".." || part === ".")) {
        return { errors: [{ text: "Invalid package import" }] };
      }
      const result = await build.resolve(name, { kind: args.kind, resolveDir: process.cwd(), namespace: "file" });
      if (!result.errors.length && result.path && result.path.includes(path.sep + "node_modules" + path.sep)) return result;
      const pkg = name.split("/").slice(0, name.startsWith("@") ? 2 : 1).join("/");
      const version = typeof dependencies[pkg] === "string" ? dependencies[pkg].replace(/^[~^]/, "") : "";
      const pin = /^[\w.-]+$/.test(version) && !/^(?:latest|\.\.?)$/i.test(version) ? "@" + version : "";
      imports[name] = "https://esm.sh/" + pkg + pin + name.slice(pkg.length);
      return { path: name, external: true };
    });
    build.onLoad({ filter: /.*/, namespace: "workspace" }, args => ({
      contents: files[args.path],
      loader: loaders[path.extname(args.path).slice(1).toLowerCase()] || "text",
      resolveDir: process.cwd(),
    }));
  },
};

esbuild.build({
  entryPoints: [entry], bundle: true, write: false, format: "esm", platform: "browser",
  target: "es2020", jsx: "automatic", minify: true, outdir: "out", entryNames: "bundle",
  define: { "process.env.NODE_ENV": '"production"' }, plugins: [plugin],
  logLevel: "silent",
}).then(result => {
  const outputs = Object.fromEntries(result.outputFiles.map(f => [path.basename(f.path), f.text]));
  process.stdout.write(JSON.stringify({ outputs, imports }));
}).catch(error => {
  const errors = (error.errors || []).slice(0, 20).map(({ text, location: loc }) =>
    (loc ? loc.file + ":" + loc.line + ":" + loc.column + " " : "") + text);
  process.stdout.write(JSON.stringify({ errors: errors.length ? errors : ["Bundle failed"] }));
});

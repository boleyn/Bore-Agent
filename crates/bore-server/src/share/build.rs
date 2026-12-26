//! Rust owns site builds, including cache invalidation, assets and metadata.
//! Compiler and image workers have only stdin/stdout and no application secrets.
use super::*;
use axum::{body::Bytes, response::Html};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::{NoExpand, Regex};
use std::{
    collections::BTreeMap,
    path::{Path as FilePath, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{Mutex, Semaphore},
};

const META: &str = "build-meta.json";
const BUILD_ERROR: &str = "站点静态构建失败";
const MAX_OUTPUT: u64 = 32 << 20;
static LIMIT: Semaphore = Semaphore::const_new(3);

async fn process(script: &str, input: &[u8]) -> Result<Vec<u8>, Error> {
    let failed = || Error::new(StatusCode::SERVICE_UNAVAILABLE, "构建工具暂不可用");
    tokio::time::timeout(Duration::from_secs(40), async {
        let _permit = LIMIT.acquire().await.map_err(|_| failed())?;
        let mut child = Command::new("node")
            .args(["--input-type=commonjs", "--eval", script])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdin = child.stdin.take().ok_or_else(failed)?;
        stdin.write_all(input).await?;
        drop(stdin);
        let mut bytes = vec![];
        child
            .stdout
            .take()
            .ok_or_else(failed)?
            .take(MAX_OUTPUT + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > MAX_OUTPUT || !child.wait().await?.success() {
            return Err(failed());
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| failed())?
}

pub(super) async fn thumbnail(input: Bytes) -> Result<Option<Vec<u8>>, Error> {
    let bytes = process(
        r#"
        const data = require("node:fs").readFileSync(0);
        require("sharp")(data, { limitInputPixels: 64000000 }).rotate()
          .resize({ width:720,height:480,fit:"inside",withoutEnlargement:true })
          .webp({quality:82}).toBuffer()
          .then(b=>process.stdout.write(b)).catch(()=>{});
    "#,
        &input,
    )
    .await?;
    Ok((!bytes.is_empty()).then_some(bytes))
}

const ENTRY: [&str; 16] = [
    "/src/main.tsx",
    "/src/main.jsx",
    "/src/main.ts",
    "/src/main.js",
    "/src/index.tsx",
    "/src/index.jsx",
    "/src/index.ts",
    "/src/index.js",
    "/index.tsx",
    "/index.jsx",
    "/index.ts",
    "/index.js",
    "/main.tsx",
    "/main.jsx",
    "/main.ts",
    "/main.js",
];
const APP: [&str; 6] = [
    "/src/App.tsx",
    "/src/App.jsx",
    "/App.tsx",
    "/App.jsx",
    "/App.ts",
    "/App.js",
];
const HTML: [&str; 2] = ["/index.html", "/public/index.html"];
const VIRTUAL: &str = "/__bore_entry__.tsx";

fn safe(path: &str) -> bool {
    shareable(path)
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|p| !matches!(p, "" | "." | ".." | META))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn html(title: &str, template: Option<&str>, css: bool, imports: &Value) -> String {
    let mut links = String::new();
    if imports.as_object().is_some_and(|o| !o.is_empty()) {
        let map = json!({"imports":imports})
            .to_string()
            .replace('<', "\\u003c");
        links.push_str(&format!(r#"<script type="importmap">{map}</script>"#));
    }
    if css {
        links.push_str(r#"<link rel="stylesheet" href="./bundle.css">"#);
    }
    let script = r#"<script type="module" src="./bundle.js"></script>"#;
    let Some(raw) = template else {
        let title = escape(title);
        return format!(
            r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title}</title>{links}</head><body><div id="root"></div>{script}</body></html>"#
        );
    };
    static DEV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)<script[^>]*type=["']module["'][^>]*src=["'][^"']*/(?:src/)?(?:main|index)\.[jt]sx?["'][^>]*></script>"#).unwrap()
    });
    static ROOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)id=["']root["']"#).unwrap());
    static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<body[^>]*>").unwrap());
    static HEAD_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</head>").unwrap());
    static BODY_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)</body>").unwrap());
    let mut out = DEV.replace_all(raw, "").into_owned();
    if !ROOT.is_match(&out)
        && let Some(body) = BODY.find(&out)
    {
        out.insert_str(body.end(), r#"<div id="root"></div>"#);
    }
    if HEAD_END.is_match(&out) {
        out = HEAD_END
            .replace(&out, NoExpand(&format!("{links}</head>")))
            .into_owned();
    } else {
        out.insert_str(0, &links);
    }
    let end = BODY_END.find(&out).map_or(out.len(), |m| m.start());
    out.insert_str(end, script);
    out
}

fn mime(ext: &str) -> &'static str {
    match ext {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "avif" => "image/avif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "eot" => "application/vnd.ms-fontobject",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

async fn generate(dir: &FilePath, project: &Document, raw: &Value) -> Result<Value, Error> {
    let mut files = BTreeMap::new();
    for (key, v) in raw.as_object().ok_or_else(|| Error::bad("站点文件无效"))? {
        let rel = key.trim().trim_start_matches('/');
        if safe(rel)
            && let Some(code) = v.as_str().or_else(|| v["code"].as_str())
        {
            files.insert(format!("/{rel}"), code);
        }
    }
    let has = |k: &&str| files.get(*k).is_some_and(|s| !s.is_empty());
    let entry = ENTRY.into_iter().find(has);
    let app = APP.into_iter().find(has);
    let template = HTML.into_iter().find(has);
    let bundle = entry.or(app).is_some();
    let mut meta = json!({"projectToken":project.get("token"),"projectUpdatedAt":project.get("updatedAt"),
        "mode":if bundle{"esbuild-bundle"}else{"static-html"},"builtAt":now(),
        "status":"error","entryFile":entry.or(app).or(template),"errors":[],"assetCount":0});
    let mut count = 0;
    let virtual_source;
    if bundle {
        if let (None, Some(component)) = (entry, app) {
            virtual_source = format!(
                r#"import React from "react"; import {{createRoot}} from "react-dom/client"; import App from "{component}"; createRoot(document.getElementById("root") || document.body.appendChild(document.createElement("div"))).render(React.createElement(App));"#
            );
            files.insert(VIRTUAL.to_owned(), &virtual_source);
        }
        let request = json!({"entry":entry.unwrap_or(VIRTUAL),"files":files,
            "dependencies":project.get_document("dependencies").cloned().unwrap_or_default()});
        let bytes = process(include_str!("compiler.cjs"), &serde_json::to_vec(&request)?).await?;
        let result: Value = serde_json::from_slice(&bytes)?;
        if let Some(errors) = result.get("errors") {
            meta["errors"] = errors.clone();
            return Ok(meta);
        }
        let outputs = &result["outputs"];
        let js = outputs["bundle.js"]
            .as_str()
            .ok_or_else(|| Error::bad(BUILD_ERROR))?;
        fs::write(dir.join("bundle.js"), js).await?;
        if let Some(css) = outputs["bundle.css"].as_str() {
            fs::write(dir.join("bundle.css"), css).await?;
            count += 1;
        }
        let index = html(
            project.get_str("name").unwrap_or("Published Site"),
            template.and_then(|t| files.get(t)).copied(),
            outputs["bundle.css"].is_string(),
            &result["imports"],
        );
        fs::write(dir.join("index.html"), index).await?;
        count += 2;
    } else if template.is_none() {
        meta["errors"] = json!([
            "项目中未找到入口文件（如 /index.html、/src/main.tsx、/App.tsx 或 /index.js）。"
        ]);
        return Ok(meta);
    }
    for (name, code) in files {
        let public = name.strip_prefix("/public/");
        let path = public.unwrap_or_else(|| name.trim_start_matches('/'));
        if !safe(path)
            || name == "/package.json"
            || (name == "/public/index.html" && template == Some("/index.html"))
        {
            continue;
        }
        if bundle {
            if matches!(
                path,
                "bundle.js" | "bundle.css" | "index.html" | "package-lock.json" | "tsconfig.json"
            ) {
                continue;
            }
            let ext = path
                .rsplit_once('.')
                .map_or(String::new(), |(_, e)| e.to_ascii_lowercase());
            if public.is_none()
                && (mime(&ext) == "application/octet-stream"
                    || matches!(ext.as_str(), "js" | "mjs"))
            {
                continue;
            }
        }
        let target = dir.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).await?;
        }
        let body = code
            .strip_prefix("data:")
            .and_then(|v| v.split_once(";base64,"))
            .and_then(|(_, v)| STANDARD.decode(v).ok());
        fs::write(target, body.as_deref().unwrap_or(code.as_bytes())).await?;
        count += 1;
    }
    meta["status"] = json!("success");
    meta["assetCount"] = json!(count);
    Ok(meta)
}

fn directory(s: &AppState, link: &str) -> Result<PathBuf, Error> {
    if !library::valid_key(link) || link.len() < 4 {
        return Err(missing());
    }
    Ok(s.root.join("data/published-sites").join(link))
}

pub(super) async fn ensure(
    s: &AppState,
    link: &str,
    project: &Document,
    fresh: Option<&Value>,
) -> Result<Value, Error> {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    // Keep the number of cache locks bounded for a server hosting many sites.
    static LOCKS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];
    let dir = directory(s, link)?;
    let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(link);
    let _lock = LOCKS[hash as usize % LOCKS.len()].lock().await;
    if fresh.is_none()
        && let Ok(raw) = fs::read(dir.join(META)).await
        && let Ok(meta) = serde_json::from_slice::<Value>(&raw)
        && meta["format"] == 1
        && meta["status"] == "success"
        && meta["projectToken"] == json!(project.get("token"))
        && meta["projectUpdatedAt"] == json!(project.get("updatedAt"))
        && fs::try_exists(dir.join("index.html")).await?
    {
        return Ok(meta);
    }
    let fetched;
    let files = match fresh {
        Some(v) => v,
        None => {
            fetched = public_files(s, project).await?;
            &fetched
        }
    };
    let stage = dir.with_file_name(format!(".build-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&stage).await?;
    let result = async {
        let mut meta = generate(&stage, project, files).await?;
        meta["format"] = json!(1);
        meta["shareId"] = json!(link);
        fs::write(stage.join(META), serde_json::to_vec(&meta)?).await?;
        if fs::try_exists(&dir).await? {
            fs::remove_dir_all(&dir).await?;
        }
        fs::rename(&stage, &dir).await?;
        Ok::<_, Error>(meta)
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_dir_all(stage).await;
    }
    result
}

pub(super) async fn serve(
    s: &AppState,
    link: &str,
    project: &Document,
    title: &str,
    path: &str,
) -> Result<Response, Error> {
    let path = path.trim_end_matches('/');
    if !safe(path) {
        return Err(missing());
    }
    let meta = ensure(s, link, project, None).await?;
    if meta["status"] != "success" {
        let errors = meta["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|e| format!("<li><pre>{}</pre></li>", escape(e)))
            .collect::<String>();
        let title = escape(title);
        let page = format!(
            r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>{title} - 构建失败</title><style>body{{font:15px system-ui;max-width:760px;margin:40px auto}}h1{{color:#dc2626;font-size:18px}}pre{{white-space:pre-wrap}}</style><h1>{BUILD_ERROR}</h1><p>请在工作区修复以下错误后重新保存或发布站点。</p><ul>{errors}</ul></html>"#
        );
        return Ok(([("cache-control", "no-store")], Html(page)).into_response());
    }
    let root = directory(s, link)?;
    let mut target = root.join(path);
    match fs::metadata(&target).await {
        Ok(stat) if stat.is_dir() => target = target.join("index.html"),
        Ok(_) => (),
        Err(_) if target.extension().is_none() => target = root.join("index.html"),
        Err(_) => return Err(missing()),
    }
    let canonical = fs::canonicalize(&target).await.map_err(|_| missing())?;
    if !canonical.starts_with(fs::canonicalize(root).await?)
        || canonical.file_name() == Some(META.as_ref())
    {
        return Err(missing());
    }
    let ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = fs::read(canonical).await.map_err(|_| missing())?;
    Ok((
        [
            ("cache-control", "private, no-cache"),
            ("content-type", mime(&ext)),
            ("x-content-type-options", "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn static_files_are_scoped_and_binary_assets_are_decoded() {
        let tmp = tempfile::tempdir().unwrap();
        let site = tmp.path().join("site");
        fs::create_dir(&site).await.unwrap();
        let meta = generate(
            &site,
            &doc! {"token":"t"},
            &json!({
                "/index.html":{"code":"home"},"public/logo.png":"data:image/png;base64,AAEC",
                "/package.json":"private","/../outside":"oops","/public/build-meta.json":"oops"
            }),
        )
        .await
        .unwrap();
        assert_eq!(meta["status"], "success");
        assert_eq!(meta["assetCount"], 2);
        assert_eq!(
            fs::read(site.join("logo.png")).await.unwrap(),
            vec![0, 1, 2]
        );
        assert!(!tmp.path().join("outside").exists());
        for bad in [
            "/file",
            "a/../b",
            "x\\y",
            "./build-meta.json",
            "build-meta.json",
            "a/./b",
            "a//b",
            ".files/attachment.txt",
            ".aistudio/memory",
            "public/.ENV.LOCAL",
            "public/.git/config",
        ] {
            assert!(!safe(bad));
        }
        let empty = generate(&site, &doc! {}, &json!({})).await.unwrap();
        assert_eq!(empty["status"], "error");
    }

    #[test]
    fn template_replaces_development_scripts_and_escapes_titles() {
        let page = html(
            "<bad>",
            Some(
                r#"<HTML><head></head><body class="outer"><script type="module" src="/src/main.tsx"></script></body></HTML>"#,
            ),
            true,
            &json!({"lib":"https://esm.sh/lib"}),
        );
        for expected in ["importmap", "id=\"root\"", "./bundle.css", "./bundle.js"] {
            assert!(page.contains(expected), "{page}");
        }
        assert!(!page.contains("/src/main.tsx"));
        assert!(html("<bad>", None, false, &Value::Null).contains("&lt;bad&gt;"));
    }

    #[tokio::test]
    #[ignore = "requires Node, esbuild and sharp from bun install"]
    async fn compiler_and_thumbnail_cli() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let app = json!({
            "/App.tsx":{"code":"import './style.css'; import title from './name'; import x from 'example-absent-package'; export default function App() { return <p>{title}{x}</p> }"},
            "/name.ts":"export default 'Bore compiler fixture'",
            "/style.css":"p{color:red}",
            "/public/a.txt":"fixture",
        });
        let project = doc! {"name":"Bore", "token":"token", "updatedAt":"now","dependencies":{"example-absent-package":"^3.0.0"}};
        let meta = generate(root, &project, &app).await.unwrap();
        assert_eq!(meta["status"], "success", "{meta}");
        let index = fs::read_to_string(root.join("index.html")).await.unwrap();
        assert!(index.contains("./bundle.css"));
        assert!(index.contains("https://esm.sh/example-absent-package@3.0.0"));
        let bundle = fs::read_to_string(root.join("bundle.js")).await.unwrap();
        assert!(bundle.contains("Bore compiler fixture"));
        let bad = generate(
            root,
            &project,
            &json!({"/main.ts":"import '/etc/missing-virtual-file';"}),
        )
        .await
        .unwrap();
        assert_eq!(bad["status"], "error");
        assert!(
            bad["errors"][0]
                .as_str()
                .unwrap()
                .contains("Cannot resolve")
        );
        let png=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=").unwrap();
        let webp = thumbnail(Bytes::from(png)).await.unwrap().unwrap();
        assert_eq!(&webp[8..12], b"WEBP");
        assert!(
            thumbnail(Bytes::from_static(b"invalid image"))
                .await
                .unwrap()
                .is_none()
        );
    }
}

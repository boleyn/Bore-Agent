//! Parse only the manifest or Markdown in memory. Uploaded paths are never
//! used as filesystem names and decompression is bounded independently of metadata.
use crate::Error;
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::read::GzDecoder;
use serde_json::Value;
use std::io::{Cursor, Read};
use zip::ZipArchive;

const MANIFEST: usize = 256 * 1024;
const SKILL: usize = 10 * 1024 * 1024;

fn invalid() -> Error {
    Error::bad("无法读取上传文件，请检查文件格式与大小。")
}
fn decode(body: &Value, limit: usize) -> Result<Vec<u8>, Error> {
    let encoded = body["fileBase64"].as_str().ok_or_else(invalid)?;
    let raw = if encoded.starts_with("data:") {
        encoded.split_once(',').ok_or_else(invalid)?.1
    } else {
        encoded
    };
    if raw.len() > limit.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let bytes = STANDARD.decode(raw).map_err(|_| invalid())?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err(invalid());
    }
    Ok(bytes)
}
fn bounded(reader: impl Read, limit: usize) -> Result<Vec<u8>, Error> {
    let mut data = vec![];
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut data)
        .map_err(|_| invalid())?;
    if data.len() > limit {
        return Err(invalid());
    }
    Ok(data)
}
fn manifest(path: &str) -> bool {
    matches!(
        path.rsplit('/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "plugin.json" | "manifest.json" | "mcp.json"
    )
}
fn from_zip(data: Vec<u8>, skill: bool) -> Result<Vec<u8>, Error> {
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(|_| invalid())?;
    if archive.len() > 4096 {
        return Err(invalid());
    }
    let name = archive
        .file_names()
        .filter(|p| !p.ends_with('/'))
        .filter_map(|path| {
            if skill {
                let filename = path.rsplit('/').next()?.to_ascii_lowercase();
                filename
                    .ends_with(".md")
                    .then_some((filename != "skill.md", path))
            } else {
                manifest(path).then_some((false, path))
            }
        })
        .min_by_key(|(fallback, _)| *fallback)
        .map(|(_, s)| s.to_owned())
        .ok_or_else(|| {
            Error::bad(if skill {
                "压缩包中未找到 SKILL.md 文件"
            } else {
                "压缩包中没有找到 MCP 配置清单。"
            })
        })?;
    bounded(
        archive.by_name(&name).map_err(|_| invalid())?,
        if skill { SKILL } else { MANIFEST },
    )
}
fn from_tar(data: Vec<u8>) -> Result<Vec<u8>, Error> {
    let tar = bounded(GzDecoder::new(Cursor::new(data)), 8 * 1024 * 1024)?;
    let mut archive = tar::Archive::new(Cursor::new(tar));
    for entry in archive.entries().map_err(|_| invalid())? {
        let entry = entry.map_err(|_| invalid())?;
        if entry.header().entry_type().is_file()
            && manifest(&entry.path().map_err(|_| invalid())?.to_string_lossy())
        {
            return bounded(entry, MANIFEST);
        }
    }
    Err(Error::bad("压缩包中没有找到 MCP 配置清单。"))
}
pub fn plugin(body: &Value) -> Result<Value, Error> {
    let filename = body["fileName"].as_str().ok_or_else(invalid)?;
    let lower = filename.to_ascii_lowercase();
    let ext = [".tar.gz", ".tgz", ".zip"]
        .into_iter()
        .find(|e| lower.ends_with(e))
        .ok_or_else(invalid)?;
    let data = decode(body, 700 * 1024)?;
    let raw = if ext == ".zip" {
        from_zip(data, false)?
    } else {
        from_tar(data)?
    };
    let mut document: Value =
        serde_json::from_slice(&raw).map_err(|_| Error::bad("配置清单不是有效的 JSON。"))?;
    if !document.is_object() {
        return Err(invalid());
    }
    document["fallbackName"] = Value::String(filename[..filename.len() - ext.len()].to_owned());
    Ok(document)
}
pub fn skill(body: &Value) -> Result<(String, String), Error> {
    let filename = body["fileName"].as_str().unwrap_or("skill.zip");
    let data = decode(body, SKILL)?;
    let raw = if filename.to_ascii_lowercase().ends_with(".md") {
        data
    } else {
        from_zip(data, true)?
    };
    let content = String::from_utf8(raw).map_err(|_| invalid())?;
    Ok((filename.to_owned(), content))
}
pub fn icon(url: &Value) -> Result<String, Error> {
    let error = || Error::bad("图标必须是 10 KB 以内、长宽不超过 1024 像素的 PNG 图片。");
    let b64 = url
        .as_str()
        .and_then(|s| s.strip_prefix("data:image/png;base64,"))
        .filter(|s| s.len() <= 13656)
        .ok_or_else(error)?;
    let data = STANDARD.decode(b64).map_err(|_| error())?;
    if !(33..=10240).contains(&data.len())
        || !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || data[16..24]
            .chunks_exact(4)
            .any(|d| !(1..=1024).contains(&u32::from_be_bytes(d.try_into().unwrap())))
    {
        return Err(error());
    }
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(data)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn nested_zip_prefers_skill_and_skips_unrelated_files() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in [
            ("README.md", "readme"),
            ("package/SKILL.md", "actual"),
            ("package/mcp.json", "{\"name\":\"tool\"}"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        let payload = json!({"fileName":"sample.zip","fileBase64":STANDARD.encode(zip.finish().unwrap().into_inner())});
        assert_eq!(skill(&payload).unwrap().1, "actual");
        assert_eq!(plugin(&payload).unwrap()["name"], "tool");
    }

    #[test]
    fn tar_gz_import_and_decompression_limits() {
        let stream = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut archive = tar::Builder::new(stream);
        let mut header = tar::Header::new_gnu();
        header.set_size(2);
        header.set_cksum();
        archive
            .append_data(&mut header, "example/plugin.json", &b"{}"[..])
            .unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        assert_eq!(
            plugin(&json!({"fileName":"demo.tar.gz","fileBase64":STANDARD.encode(bytes)})).unwrap()
                ["fallbackName"],
            "demo"
        );
        assert!(bounded(Cursor::new(vec![0; 20]), 10).is_err());
    }
}

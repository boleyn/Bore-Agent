//! Keep paths interoperable with shared/chat/attachmentPath.ts. In
//! particular, JS string limits and replacement operate on UTF-16 units.
use super::*;
pub(super) fn segment(value: &str) -> String {
    let out: String = value
        .encode_utf16()
        .take(120)
        .map(|unit| {
            let c = char::from_u32(unit as u32).unwrap_or('_');
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "unknown".into()
    } else {
        out
    }
}
pub(super) fn filename(raw: &str) -> String {
    let base = raw
        .trim()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    let cleaned = base
        .chars()
        .filter(|c| !c.is_ascii_control())
        .map(|c| if "\\/:\"*?<>|".contains(c) { '_' } else { c })
        .collect::<String>();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut remaining = 180;
    let name = cleaned
        .trim_start_matches('.')
        .chars()
        .take_while(|c| {
            if c.len_utf16() > remaining {
                return false;
            }
            remaining -= c.len_utf16();
            true
        })
        .collect::<String>();
    if name.is_empty() { "file".into() } else { name }
}
pub(super) fn image(name: &str, mime: &str) -> bool {
    match name.rsplit('/').next().and_then(|s| s.rsplit_once('.')) {
        Some((base, ext)) if !base.is_empty() => matches!(
            ext.to_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp"
        ),
        _ => mime.to_ascii_lowercase().starts_with("image/"),
    }
}
pub(super) fn root(token: &str, chat: &str) -> String {
    format!("chat_uploads/{}/{}/.files", segment(token), segment(chat))
}
pub(super) fn normalize(raw: &str) -> Result<Path, Error> {
    let raw = raw.replace('\\', "/");
    let key = raw
        .trim()
        .split('/')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    if !key.starts_with("chat_uploads/") || key.len() > 1024 || key.contains('\0') {
        return Err(Error::bad("文件路径非法"));
    }
    Path::parse(key).map_err(|_| Error::bad("文件路径非法"))
}
pub(super) fn scoped(raw: &str, token: &str, chat: Option<&str>) -> Result<Path, Error> {
    let key = normalize(raw)?;
    let prefix = if let Some(chat) = chat {
        format!("{}/", root(token, chat))
    } else {
        format!("chat_uploads/{}/", segment(token))
    };
    if !key.as_ref().starts_with(&prefix) {
        return Err(Error::new(StatusCode::FORBIDDEN, "无权限访问该文件"));
    }
    Ok(key)
}
pub(super) fn mirror(token: &str, location: &Path, name: &str) -> Result<Path, Error> {
    let mut name = filename(name);
    if name == "file" {
        name = filename(location.filename().unwrap_or("file"))
    }
    let parts = location.as_ref().split('/').collect::<Vec<_>>();
    let dir = match parts.as_slice() {
        ["chat_uploads", _, _, ".files", "images" | "files", uuid, _]
            if uuid.len() == 36 && Uuid::parse_str(uuid).is_ok() =>
        {
            format!("{uuid}/")
        }
        _ => String::new(),
    };
    Path::parse(format!("projects/{token}/files/.files/{dir}{name}"))
        .map_err(|_| Error::bad("文件路径非法"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn node_compatible_names() {
        assert_eq!(segment("ab:🚀 1"), "ab____1");
        assert_eq!(filename("../.报告: a  *\n?.csv"), "报告_ a __.csv");
        assert_eq!(filename("..."), "file");
        assert!(!image("a.txt", "image/png"));
        assert!(image("iMaGe.PNG", "application/octet-stream"));
    }
    #[test]
    fn chat_isolation_and_legacy_mirrors() {
        let raw = "/chat_uploads/p/a/.files/files/12345678-1234-1234-1234-123456789012/a.txt";
        let file = scoped(raw, "p", Some("a")).unwrap();
        assert_eq!(
            mirror("p", &file, "abc.txt").unwrap().as_ref(),
            "projects/p/files/.files/12345678-1234-1234-1234-123456789012/abc.txt"
        );
        assert!(scoped(raw, "q", None).is_err());
        assert!(scoped(raw, "p", Some("b")).is_err());
        assert!(scoped("chat_uploads/p/a/.files/../../b/f", "p", Some("a")).is_err());
        let old = normalize("chat_uploads/p/a/.files/files/a.txt").unwrap();
        assert_eq!(
            mirror("p", &old, "file").unwrap().as_ref(),
            "projects/p/files/.files/a.txt"
        );
    }
}

//! The CLI, cloud host and web gateway read the same SKILL.md headers.
use serde_json::Value;

fn parse(content: &str) -> (Value, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let text = content.trim_start();
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next().filter(|line| line.trim_end() == "---") else {
        return (Value::Null, content);
    };
    let mut offset = open.len();
    for line in lines {
        // An indented "---" inside a YAML block scalar is part of its value.
        if line.trim_end() == "---" {
            let header = &text[open.len()..offset];
            let meta = if header.len() <= 64 * 1024 {
                serde_yaml::from_str(header).unwrap_or_default()
            } else {
                Value::Null
            };
            return (meta, &text[offset + line.len()..]);
        }
        offset += line.len();
    }
    (Value::Null, content)
}

pub fn frontmatter(content: &str) -> Value {
    parse(content).0
}

pub fn metadata(content: &str) -> (String, String) {
    let front = frontmatter(content);
    let field = |k: &str| front[k].as_str().unwrap_or("").trim().to_owned();
    (field("name"), field("description"))
}

/// Regenerate a single inert header, even if the original looked valid. The
/// SDK uses YAML 1.1 with a permissive fallback. JSON is valid flow-style YAML
/// and quotes strings such as "yes", newlines and keys that could act as tags.
pub fn hermes_manifest(name: &str, description: &str, content: &str) -> String {
    let (front, body) = parse(content);
    let mut meta = match front {
        Value::Object(map) => map,
        _ => Default::default(),
    };
    // skill_view can install top-level deps even when preprocess is disabled.
    // Do not let the SDK expand a merge key after this policy was applied.
    meta.remove("<<");
    let deps = meta.remove("deps");
    let declared = meta.remove("description").unwrap_or_default();
    let original = declared.as_str().filter(|s| !s.trim().is_empty());
    let desc = if description.trim().is_empty()
        || (meta.get("name").and_then(Value::as_str) == Some(name)
            && deps.is_none()
            && original.is_some())
    {
        original.unwrap_or(name)
    } else {
        description
    };
    meta.insert("name".into(), name.into());
    meta.insert("description".into(), desc.into());
    format!("---\n{}\n---\n{body}", Value::Object(meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_manifest_preserves_metadata_and_body_without_activation() {
        let source = "\u{feff}---\r\nname: off\r\ndescription: |-\r\n  line one\r\n  ---\r\n  line two\r\nmetadata:\r\n  hermes:\r\n    tags: [notes]\r\nplatforms: [linux]\r\ndeps: [example]\r\n---\r\n\nBody\r\n";
        let staged = hermes_manifest("off", "", source);
        let (meta, body) = parse(&staged);
        assert_eq!(meta["name"], "off");
        assert_eq!(meta["description"], "line one\n---\nline two");
        assert_eq!(meta["metadata"]["hermes"]["tags"][0], "notes");
        assert_eq!(meta["platforms"][0], "linux");
        assert!(meta.get("deps").is_none());
        assert_eq!(body, "\nBody\r\n");
    }

    #[test]
    fn header_cannot_be_injected_through_merges_descriptions_or_malformed_yaml() {
        for source in [
            "---\nname: wrong\ndeps: [broken\n---\nGuide",
            "---\n<<: {deps: [example]}\n---\nGuide",
            "---\n\"de\\x70s\": [example]\n---\nGuide",
            "---\nname: other\ndeps: example\nGuide",
            "Guide",
        ] {
            let desc = "Notes\n---\ndeps: [example]";
            let manifest = hermes_manifest("yes", desc, source);
            let (meta, body) = parse(&manifest);
            assert_eq!(meta["name"], "yes");
            assert_eq!(meta["description"], desc);
            assert!(meta.get("deps").is_none() && meta.get("<<").is_none());
            assert!(body.ends_with("Guide"));
        }
    }
}

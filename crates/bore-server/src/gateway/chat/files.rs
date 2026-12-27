use super::{Context, Error, trimmed};
use serde_json::{Value, json};

pub(super) fn with_uploads(base: &Value, uploads: Value) -> Value {
    let Value::Object(mut result) = uploads else {
        return base.clone();
    };
    if let Some(files) = base.as_object() {
        result.extend(files.clone());
    }
    Value::Object(result)
}

pub(super) fn stored(files: Value, skill: &Value) -> Value {
    let Some(name) = trimmed(skill) else {
        return files;
    };
    let Value::Object(map) = files else {
        return json!({});
    };
    let public = format!("/{name}/");
    let prefix = format!("/skills/{name}/");
    Value::Object(
        map.into_iter()
            .map(|(path, file)| {
                let key = if path.starts_with(&prefix) {
                    path
                } else if path.starts_with(&public) {
                    format!("/skills{path}")
                } else if matches!(path.as_str(), "/SKILL.md" | "/_meta.json")
                    || path.starts_with("/scripts/")
                {
                    format!("{prefix}{}", path.trim_start_matches('/'))
                } else {
                    path
                };
                (key, file)
            })
            .collect(),
    )
}

// Take the root from the changed files. A skill may have just been renamed.
fn public(files: Value) -> Value {
    let Value::Object(map) = files else {
        return files;
    };
    let mut root = None;
    for path in map.keys() {
        let Some((base, rest)) = path.strip_prefix('/').and_then(|p| p.split_once('/')) else {
            continue;
        };
        if !base.eq_ignore_ascii_case("skills") {
            continue;
        }
        let Some((name, relative)) = rest.split_once('/') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let manifest = relative.eq_ignore_ascii_case("SKILL.md");
        if root.is_none() || manifest {
            root = Some(format!("/{base}/{name}/"));
        }
        if manifest {
            break;
        }
    }
    let Some(prefix) = root else {
        return Value::Object(map);
    };
    Value::Object(
        map.into_iter()
            .map(|(path, file)| {
                let path = if path.starts_with(&prefix) {
                    path["/skills".len()..].to_owned()
                } else {
                    path
                };
                (path, file)
            })
            .collect(),
    )
}

fn normalize(files: &Value) -> Value {
    let mut result = json!({});
    for (key, value) in files.as_object().into_iter().flatten() {
        let Some(code) = value["code"].as_str() else {
            continue;
        };
        let mut path = key.trim().replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        if !path.starts_with('/') {
            path.insert(0, '/');
        }
        result[path] = json!({"code":code});
    }
    result
}

fn changes(prepared: &Value, files: &Value) -> Value {
    let normalized = normalize(files);
    if prepared["target"]["kind"] == "skill" {
        stored(normalized, &prepared["target"]["name"])
    } else {
        normalized
    }
}

/// Map an intermediate files_updated payload to editor-visible paths.
pub(crate) fn file_event(prepared: &Value, files: &Value) -> Value {
    let updated = changes(prepared, files);
    if prepared["target"]["kind"] == "skill" {
        public(updated)
    } else {
        updated
    }
}

fn size(code: &str) -> usize {
    if let Some((mime, base64)) = code
        .strip_prefix("data:")
        .and_then(|v| v.split_once(";base64,"))
        && !mime.contains(',')
        && !base64.contains(['\r', '\n'])
    {
        base64.trim_end_matches('=').len() * 3 / 4
    } else {
        code.len()
    }
}

pub(super) async fn commit(
    ctx: &Context,
    prepared: &Value,
    result: &Value,
    id: &str,
) -> Result<(Value, Option<Value>), Error> {
    let files = changes(prepared, &result["updatedFiles"]);
    let Some(updated) = files.as_object().filter(|v| !v.is_empty()) else {
        return Ok((Value::Null, None));
    };
    let target = &prepared["target"];
    let versioned = prepared["conversationId"].is_string();
    let mut request = json!({
        "action":"commit", "token":ctx.token, "chatId":ctx.chat, "kind":target["kind"],
        "assistantMessageId":id, "versioned":versioned,
    });
    request["before"] = normalize(&prepared["baseFiles"]);
    request["files"] = files.clone();
    let response = crate::projects::bridge(&ctx.s, &ctx.uid, request).await?;
    let mut artifacts = Value::Null;
    let mut event = json!({"subtype":"files_updated","persisted":true});
    if let Some(version) = trimmed(&response["version"]) {
        let sizes: Vec<_> = updated
            .iter()
            .map(|(path, file)| {
                let size = size(file["code"].as_str().unwrap_or_default());
                json!({"path":path,"size":size})
            })
            .collect();
        artifacts = json!({"version":version,"sizes":sizes});
        event["artifactVersion"] = json!(version);
    }
    let skill = target["kind"] == "skill";
    event["files"] = if skill { public(files) } else { files };
    let linked = (skill && versioned).then(|| event["files"].clone());
    ctx.emit("stream_event", event).await?;
    Ok((artifacts, linked))
}

#[test]
fn version_sizes_use_utf8_and_decoded_binary_lengths() {
    assert_eq!(size("周报"), 6);
    assert_eq!(size("data:image/png;base64,AA=="), 1);
    assert_eq!(size("data:application/octet-stream;base64,AP8="), 2);
    assert_eq!(size("data:text/plain;base64,YWJj"), 3);
}

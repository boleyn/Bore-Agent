//! Report the preview's recent diagnostics without emitting development-server chatter.
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};

static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*m").unwrap());
static NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)hot update|hot reload|fast refresh|hmr|rebuild|compiled successfully|waiting for update signal|websocket connected"
).unwrap()
});
static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(error|failed|exception|cannot|module not found|syntaxerror)\b").unwrap()
});

fn clean(text: &Value) -> String {
    COLOR
        .replace_all(text.as_str().unwrap_or_default(), "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1200)
        .collect()
}

fn recent(values: &Value, limit: usize) -> Vec<Value> {
    let mut rows = values
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter_map(|item| {
            let text = clean(&item["text"]);
            if text.is_empty() || NOISE.is_match(&text) {
                return None;
            }
            let mut item = item.clone();
            item["text"] = json!(text);
            Some(item)
        })
        .take(limit)
        .collect::<Vec<_>>();
    rows.reverse();
    rows
}

pub(super) fn report(info: &Value, options: &Value) -> Value {
    if !info.is_object() {
        return json!({"ok":false,"message":"No Sandpack compile info yet. Run the preview once, then call compile_project again."});
    }
    let limit = options["limit"]
        .as_f64()
        .filter(|v| *v != 0.0)
        .unwrap_or(30.0)
        .clamp(1.0, 200.0) as usize;
    let mut events = recent(&info["events"], limit);
    let mut logs = recent(&info["logs"], limit);
    let mut seen = HashSet::new();
    let mut errors = info["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .map(clean)
        .filter(|v| !v.is_empty() && !NOISE.is_match(v) && seen.insert(v.clone()))
        .collect::<Vec<_>>();
    if errors.is_empty() && info["status"] == "error" {
        errors.extend(
            events
                .iter()
                .chain(&logs)
                .filter_map(|v| v["text"].as_str())
                .filter(|v| ERROR.is_match(v) && seen.insert(v.to_string()))
                .map(str::to_owned),
        );
    }
    if options["includeEvents"] == false {
        events.clear();
    }
    if options["includeLogs"] == false {
        logs.clear();
    }
    json!({"ok":true,"status":info["status"],"updatedAt":info["updatedAt"],
        "lastEventType":info["lastEventType"].as_str().unwrap_or_default(),
        "lastEventText":clean(&info["lastEventText"]),
        "errors":&errors[errors.len().saturating_sub(limit)..],"events":events,"logs":logs})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_errors_survive_noise_and_hidden_logs() {
        let info = json!({"status":"error","logs":[{"text":"before"},{"text":"\u{1b}[31mSyntaxError:\n invalid "},{"text":"[HMR]"}],
            "events":[{"type":"warn","text":"error  one"}],"errors":["Hot update"]});
        let result = report(&info, &json!({"includeLogs":false,"limit":1}));
        assert_eq!(result["logs"], json!([]));
        assert_eq!(result["events"][0]["text"], "error one");
        assert_eq!(result["errors"], json!(["SyntaxError: invalid"]));
        assert_eq!(report(&Value::Null, &Value::Null)["ok"], false);
    }
    #[test]
    fn supplied_errors_are_deduplicated_and_bounded() {
        let info = json!({"errors":["old","failed"," failed ","third","old"]});
        assert_eq!(
            report(&info, &json!({"limit":2}))["errors"],
            json!(["failed", "third"])
        );
    }
}

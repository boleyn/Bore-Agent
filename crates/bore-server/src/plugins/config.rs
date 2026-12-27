//! Operator policy and user-specific remote MCP configurations are read by
//! the server. Prompts include only source identifiers and display labels.
use super::*;

fn parse_policy(raw: &str) -> Result<Value, Error> {
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    let invalid = || Error::internal("invalid AGENT_PLUGINS");
    let value: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
    for (name, ids) in value.as_object().ok_or_else(invalid)? {
        if !matches!(name.as_str(), "enabled" | "disabled") {
            return Err(invalid());
        }
        for item in ids.as_array().ok_or_else(invalid)? {
            let id = item.as_str().ok_or_else(invalid)?;
            // Fail closed on typos in an operator's deny-list.
            if !matches!(
                id,
                "mcp"
                    | "file"
                    | "terminal"
                    | "planning"
                    | "memory"
                    | "project"
                    | "web"
                    | "skills"
                    | "delegation"
                    | "schedules"
                    | "site-connections"
                    | "library-spaces"
                    | "browser"
                    | "goal"
            ) {
                return Err(invalid());
            }
        }
    }
    Ok(value)
}
pub(super) fn policy() -> Result<Value, Error> {
    parse_policy(&env::var("AGENT_PLUGINS").unwrap_or_default())
}
pub(super) fn enabled_mcp(item: &Value, owner: &str) -> bool {
    owned(item, owner)
        && item["kind"] == "mcp"
        && item["installed"] == true
        && item["enabled"] == true
}
fn imported(item: &Value, owner: &str) -> Option<Value> {
    if !enabled_mcp(item, owner) {
        return None;
    }
    mcp::settings(item).ok()?;
    Some(json!({"name":item["id"],"displayName":item["name"]}))
}
pub(crate) async fn runtime(
    state: &AppState,
    owner: &str,
    subagent: bool,
) -> Result<(Value, Vec<Value>), Error> {
    let policy = policy()?;
    let configs = if subagent {
        Vec::new()
    } else {
        records(state)
            .await?
            .iter()
            .filter_map(|item| imported(item, owner))
            .collect()
    };
    Ok((policy, configs))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imports_only_enabled_owned_https_servers() {
        let plugin = json!({"ownerId":"u","isCustom":true,"id":"calendar","name":"Calendar","kind":"mcp","enabled":true,"installed":true,"endpointUrl":"https://example.org/mcp","configValues":{"apiKey":"bearer x"}});
        let config = imported(&plugin, "u").unwrap();
        assert_eq!(config, json!({"name":"calendar","displayName":"Calendar"}));
        assert!(imported(&plugin, "other").is_none());
        for (name, value) in [
            ("kind", json!("skill")),
            ("isCustom", json!(false)),
            ("enabled", json!(false)),
            ("installed", json!(false)),
            ("configValues", json!({"endpointUrl":"http://127.0.0.1/"})),
            ("configValues", json!({"apiKey":"x\ninvalid"})),
        ] {
            let mut invalid = plugin.clone();
            invalid[name] = value;
            assert!(imported(&invalid, "u").is_none());
        }
    }
    #[test]
    fn policy_is_a_list_of_ids_never_a_module_path() {
        assert!(parse_policy(r#"{"enabled":["mcp","web"],"disabled":[]}"#).is_ok());
        for raw in [
            "[]",
            "null",
            r#"{"other":[]}"#,
            r#"{"enabled":false}"#,
            r#"{"disabled":["/src/plugin.js"]}"#,
            r#"{"enabled":["-x"]}"#,
            r#"{"disabled":["termnal"]}"#,
        ] {
            assert!(parse_policy(raw).is_err());
        }
    }
}

//! MCP payload handling shared by host stdio and platform HTTP sessions.
//! Each transport keeps its own credentials, request IDs and deadlines.
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub read_only: bool,
    pub parameters: Value,
}

impl Tool {
    fn parse(value: &Value) -> Result<Self, &'static str> {
        let name = value["name"].as_str().ok_or("Missing MCP tool name")?;
        if name.trim().is_empty() || name.chars().any(char::is_control) {
            return Err("Invalid MCP tool name");
        }
        let mut parameters = if value["inputSchema"].is_object() {
            value["inputSchema"].clone()
        } else {
            json!({})
        };
        parameters["type"] = json!("object");
        if !parameters["properties"].is_object() {
            parameters["properties"] = json!({});
        }
        Ok(Self {
            name: name.to_owned(),
            description: value["description"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            read_only: value["annotations"]["readOnlyHint"] == true,
            parameters,
        })
    }
}

#[derive(Default)]
pub struct Discovery {
    tools: Vec<Tool>,
    names: HashSet<String>,
    cursors: HashSet<String>,
    bytes: usize,
}

impl Discovery {
    /// Pass each tools/list result object, discarding the discovery on error.
    /// A final page has no cursor and counts toward the 100 page budget.
    pub fn push(&mut self, page: &Value) -> Result<Option<String>, &'static str> {
        for entry in page["tools"].as_array().ok_or("Missing MCP tools list")? {
            if self.tools.len() >= 100 {
                return Err("Too many MCP tools");
            }
            let tool = Tool::parse(entry)?;
            if !self.names.insert(tool.name.to_lowercase()) {
                return Err("Duplicate MCP tool name");
            }
            self.bytes += serde_json::to_vec(&tool)
                .map_err(|_| "Invalid MCP tool schema")?
                .len();
            if self.bytes > 2 * 1024 * 1024 {
                return Err("MCP tool definitions exceed 2 MiB");
            }
            self.tools.push(tool);
        }
        let Some(cursor) = page["nextCursor"].as_str().filter(|c| !c.is_empty()) else {
            return Ok(None);
        };
        if self.cursors.len() >= 99 {
            return Err("Too many MCP discovery pages");
        }
        if cursor.len() > 4096 || !self.cursors.insert(cursor.to_owned()) {
            return Err("Invalid MCP pagination cursor");
        }
        Ok(Some(cursor.to_owned()))
    }

    pub fn finish(self) -> Vec<Tool> {
        self.tools
    }
}

/// Convert a tools/call result into the common runtime reply format.
pub fn call_result(value: &Value) -> Value {
    let content = match &value["content"] {
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| match block {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                _ if block["type"] == "text" => block["text"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| block.to_string()),
                _ => block.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let content = if content.is_empty() {
        "(empty mcp result)"
    } else {
        &content
    };
    json!({"content":content, "isError":value["isError"]==true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_schema_and_read_only_hints_across_pages() {
        let mut discovery = Discovery::default();
        let first = json!({"tools":[{
            "name":"find", "description":"  Look up  ", "annotations":{"readOnlyHint":true},
            "inputSchema":{"properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}
        }],"nextCursor":"next"});
        assert_eq!(discovery.push(&first).unwrap().as_deref(), Some("next"));
        let last = json!({"tools":[{"name":"change","annotations":{"readOnlyHint":"true"},"inputSchema":{"properties":[]}}]});
        assert_eq!(discovery.push(&last).unwrap(), None);
        let tools = discovery.finish();
        assert_eq!(tools.len(), 2);
        assert!(tools[0].read_only);
        assert_eq!(tools[0].description, "Look up");
        assert_eq!(tools[0].parameters["required"][0], "id");
        assert_eq!(tools[0].parameters["additionalProperties"], false);
        assert!(!tools[1].read_only);
        assert_eq!(
            tools[1].parameters,
            json!({"type":"object","properties":{}})
        );
    }

    #[test]
    fn rejects_ambiguous_and_excessive_definitions() {
        let mut discovery = Discovery::default();
        discovery
            .push(&json!({"tools":[{"name":"Find"}],"nextCursor":"next"}))
            .unwrap();
        assert!(discovery.push(&json!({"tools":[{"name":"FIND"}]})).is_err());
        for page in [
            json!({}),
            json!({"tools":[{"name":" " }]}),
            json!({"tools":[{"name":"find\n" }]}),
            json!({"tools":(0..101).map(|n|json!({"name":n.to_string()})).collect::<Vec<_>>()}),
        ] {
            assert!(Discovery::default().push(&page).is_err());
        }
        let mut discovery = Discovery::default();
        let doc = "x".repeat(1024 * 1024);
        discovery
            .push(&json!({"tools":[{"name":"a","description":doc}],"nextCursor":"next"}))
            .unwrap();
        assert!(
            discovery
                .push(&json!({"tools":[{"name":"b","description":doc}]}))
                .is_err()
        );
    }

    #[test]
    fn stops_repeated_oversized_and_excessive_cursors() {
        let mut discovery = Discovery::default();
        let page = json!({"tools":[],"nextCursor":"again"});
        assert!(discovery.push(&page).is_ok());
        assert!(discovery.push(&page).is_err());
        assert!(
            Discovery::default()
                .push(&json!({"tools":[],"nextCursor":"x".repeat(4097)}))
                .is_err()
        );
        let mut discovery = Discovery::default();
        for n in 1..100 {
            assert!(
                discovery
                    .push(&json!({"tools":[],"nextCursor":n.to_string()}))
                    .is_ok()
            );
        }
        assert!(
            discovery
                .push(&json!({"tools":[],"nextCursor":"100"}))
                .is_err()
        );
    }

    #[test]
    fn text_and_non_text_blocks_keep_their_order() {
        let reply = call_result(
            &json!({"isError":true,"content":[{"type":"text","text":"a"},{"uri":"b"},"c"]}),
        );
        assert_eq!(
            reply,
            json!({"content":"a\n{\"uri\":\"b\"}\nc","isError":true})
        );
        assert_eq!(call_result(&json!({}))["content"], "(empty mcp result)");
    }
}

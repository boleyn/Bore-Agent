//! Remote MCP is opt-in by source. Discovery stays lazy and is shared only
//! within this turn. No handle or remote endpoint is included in a prompt.
use super::{Error, Snapshot, Tools, Value, json};
use std::time::Duration;

impl Tools {
    async fn remote(&self, source: &str) -> Result<&Value, Error> {
        self.remotes
            .get(source)
            .ok_or_else(Error::forbidden)?
            .get_or_try_init(|| {
                crate::plugins::mcp_tool(
                    &self.ctx.s,
                    &self.ctx.uid,
                    json!({"op":"open","plugin":source}),
                )
            })
            .await
    }

    pub(super) async fn search(&self, snapshot: &Snapshot, args: &Value) -> Result<Value, Error> {
        let result = crate::catalog::search(
            &self.ctx.s,
            &self.ctx.uid,
            json!({"catalog":snapshot.catalog,"args":args}),
        )
        .await?;
        let Some(source) = result["loadSource"].as_str() else {
            return Ok(result);
        };
        let remote = self.remote(source).await?;
        let mut catalog = snapshot.catalog.clone();
        catalog["tools"] = remote_tools(remote, source, snapshot.plan);
        crate::catalog::search(
            &self.ctx.s,
            &self.ctx.uid,
            json!({"catalog":catalog,"args":args,"loaded":true}),
        )
        .await
    }

    pub(super) async fn invoke_remote(
        &self,
        source: &str,
        name: &str,
        args: &Value,
        mode: &str,
    ) -> Result<Value, Error> {
        let remote = self.remote(source).await?;
        let tool = visible(remote, mode == "plan")
            .find(|t| t["name"] == name)
            .ok_or_else(|| Error::bad("Unknown or disabled MCP tool."))?;
        // Do not run an untrusted schema compiler on the async executor.
        let schema = tool["parameters"].clone();
        let input = args.clone();
        let valid = tokio::task::spawn_blocking(move || accepts(&schema, &input))
            .await
            .map_err(Error::internal)?;
        if !valid {
            return Err(Error::bad("Invalid MCP tool schema or arguments."));
        }
        crate::plugins::mcp_tool(&self.ctx.s, &self.ctx.uid, json!({
            "op":"call","handle":remote["handle"],"tool":name,"arguments":args,"plan":mode=="plan"
        })).await
    }
}

fn visible(remote: &Value, plan: bool) -> impl Iterator<Item = &Value> {
    remote["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |tool| !plan || tool["readOnly"] == true)
}

pub(super) fn remote_tools(remote: &Value, source: &str, plan: bool) -> Value {
    Value::Array(visible(remote,plan).filter_map(|tool|{
        let name=format!("mcp__{source}__{}",tool["name"].as_str()?);
        let description=tool["description"].as_str().filter(|s|!s.is_empty()).unwrap_or(&name);
        Some(json!({"name":name,"toolset":"mcp","description":description,"parameters":tool["parameters"]}))
    }).collect())
}

pub(super) fn accepts(schema: &Value, args: &Value) -> bool {
    // The crate is built without resolve-http/resolve-file. Use linear regexes
    // for schemas supplied by third-party providers.
    jsonschema::options()
        .should_validate_formats(false)
        .with_pattern_options(jsonschema::PatternOptions::regex())
        .build(schema)
        .is_ok_and(|v| v.is_valid(args))
}

impl Drop for Tools {
    fn drop(&mut self) {
        let handles: Vec<_> = self
            .remotes
            .values()
            .filter_map(|c| c.get()?.get("handle").cloned())
            .collect();
        if handles.is_empty() {
            return;
        }
        let ctx = self.ctx.detached();
        tokio::spawn(async move {
            let close = async {
                for handle in handles {
                    let _ = crate::plugins::mcp_tool(
                        &ctx.s,
                        &ctx.uid,
                        json!({"op":"close","handle":handle}),
                    )
                    .await;
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(5), close).await;
        });
    }
}

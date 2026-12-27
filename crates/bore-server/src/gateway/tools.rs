//! One authenticated turn owns its tool catalog and remote MCP sessions. A host
//! receives only the authorized schemas. Returning a frame cannot add grants.
use super::Context;
use crate::Error;
use bore_agent::catalog::Catalog;
use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::sync::OnceCell;

mod manifest;
mod remote;
#[cfg(test)]
mod tests;
use manifest::{Permissions, Snapshot};

pub(super) enum Dispatch {
    Done(Value),
    PlanApproved(Value),
    // These handlers need the current workspace, task group or goal. Only
    // validated calls from this turn's permitted catalog reach the caller.
    Delegate { name: String, args: Value },
}

pub(super) struct Tools {
    ctx: Context,
    permissions: Permissions,
    active: Snapshot,
    execution: Option<Snapshot>,
    remotes: HashMap<String, OnceCell<Value>>,
}

fn failure(content: impl Into<String>) -> Value {
    json!({"isError":true, "content":content.into()})
}

impl Tools {
    pub(super) fn new(
        ctx: &Context,
        prepared: &Value,
        runtime: &Value,
        cloud: bool,
        child: bool,
        mode: &str,
    ) -> Self {
        let permissions = Permissions::new(prepared, runtime, &ctx.profile, cloud, child);
        let active = permissions.snapshot(mode);
        let execution = (mode == "plan" && !child).then(|| permissions.snapshot("default"));
        let remotes = permissions
            .sources
            .iter()
            .map(|source| (source["id"].as_str().unwrap().to_owned(), OnceCell::new()))
            .collect();
        Self {
            ctx: ctx.clone(),
            permissions,
            active,
            execution,
            remotes,
        }
    }

    pub(super) fn enabled(&self, id: &str) -> bool {
        self.permissions.enabled(id)
    }

    pub(super) fn sources(&self) -> Value {
        Value::Array(self.permissions.sources.clone())
    }

    pub(super) fn start(&self) -> Value {
        let execution = self.execution.as_ref().unwrap_or(&self.active);
        let mut data = json!({
            "catalog": self.active.catalog,
            "tools": self.active.schemas,
            "hostTools": execution.host_tools(),
            "hostMcp": self.enabled("mcp") && !self.permissions.child,
        });
        if self.execution.is_some() {
            data["executionCatalog"] = execution.catalog.clone();
            data["executionTools"] = execution.schemas.clone();
        }
        data
    }

    fn snapshot(&self, mode: &str) -> &Snapshot {
        match (&self.execution, mode) {
            (Some(snapshot), "default") => snapshot,
            _ => &self.active,
        }
    }

    pub(super) fn schemas(&self, mode: &str) -> &Value {
        &self.snapshot(mode).schemas
    }

    pub(super) async fn dispatch(&self, frame: &Value, mode: &str) -> Result<Dispatch, Error> {
        let id = crate::param(frame, "id")?;
        let outer = crate::param(frame, "name")?;
        if frame["mode"] != mode || !frame["input"].is_object() {
            return Err(Error::bad("Invalid host tool request"));
        }
        // Invalid model arguments are recoverable. Invalid host envelopes above
        // terminate the turn, since a connector must not change its own mode.
        let result = self.invoke(outer, &frame["input"], id, mode).await;
        Ok(result.unwrap_or_else(|err| Dispatch::Done(failure(err.1))))
    }

    async fn invoke(
        &self,
        outer: &str,
        input: &Value,
        id: &str,
        mode: &str,
    ) -> Result<Dispatch, Error> {
        let snapshot = self.snapshot(mode);
        let (name, args) = snapshot.unpack(outer, input)?;
        if name == "search_tools" {
            return Ok(Dispatch::Done(self.search(snapshot, args).await?));
        }
        if let Some(rest) = name.strip_prefix("mcp__")
            && let Some((source, tool)) = rest.split_once("__")
        {
            return Ok(Dispatch::Done(
                self.invoke_remote(source, tool, args, mode).await?,
            ));
        }
        let name = snapshot.validated(name, args)?;
        let ctx = &self.ctx;
        let token = &ctx.token;
        let chat = &ctx.chat;
        let result = match name {
            "AgentTask" if args["action"] == "cancel" && mode == "plan" => {
                failure("Cancellation is disabled in plan mode.")
            }
            "Agent" | "AgentTask" | "Skill" | "DeviceBash" | "LocalBrowser" | "update_goal" => {
                return Ok(Dispatch::Delegate {
                    name: name.into(),
                    args: args.clone(),
                });
            }
            "TodoWrite" | "update_plan" | "AskUserQuestion" | "ExitPlanMode" => {
                let result = self.planning(name, id, args, mode).await?;
                if name == "ExitPlanMode" && mode == "plan" && result["approved"] == true {
                    return Ok(Dispatch::PlanApproved(result));
                }
                result
            }
            "Memory" => crate::memory::handle(
                &ctx.s,
                &ctx.uid,
                json!({
                    "projectToken":token, "permissionMode":mode, "subagent":self.permissions.child,
                    "cloud":false, "input":args
                }),
            )
            .await?,
            "session_search" => {
                let mut request = json!({"projectToken":token,"chatId":chat,"query":args["query"]});
                if let Some(limit) = args.get("limit") {
                    request["limit"] = limit.clone();
                }
                let data = tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    crate::recall::search(&ctx.s, &ctx.uid, request),
                )
                .await
                .map_err(|_| Error::bad("Session search timed out."))??;
                json!({"content":data.to_string()})
            }
            "compile_project" => {
                let data = crate::projects::bridge(
                    &ctx.s,
                    &ctx.uid,
                    json!({"action":"compile","token":token,"options":args}),
                )
                .await?;
                json!({"content":data.to_string()})
            }
            "WebFetch" => crate::models::web_fetch(json!({"url":args["url"]})).await?,
            "WebSearch" => {
                let data = crate::models::web_search(json!({"query":args["query"]})).await?;
                json!({"content":data.as_str().map(str::to_owned).unwrap_or_else(||data.to_string())})
            }
            "CreateLibrarySpace" | "FindLibraryPages" | "ReadLibraryPage" | "EditLibraryPage"
            | "RenameLibraryPage" | "CreateLibraryPage" => {
                let data = crate::library::tool(
                    &ctx.s,
                    &ctx.uid,
                    json!({
                        "name":name,"token":token,"chatId":chat,"toolUseId":id,"input":args
                    }),
                )
                .await?;
                json!({"content":data.to_string()})
            }
            "get_site_status" | "publish_site" | "unpublish_site" | "ConnectSitePlugin" => {
                let data = crate::share::tool(
                    &ctx.s,
                    &ctx.uid,
                    json!({"name":name,"projectToken":token,"input":args}),
                )
                .await?;
                if name == "ConnectSitePlugin" {
                    json!({"content":data["note"]})
                } else {
                    json!({"content":data.to_string(),"isError":data["error"].is_string()})
                }
            }
            "ScheduleTask" => {
                let task = crate::operations::schedules::draft(
                    &ctx.s,
                    &ctx.uid,
                    json!({"token":token,"chatId":chat,"spec":args}),
                )
                .await?;
                let next = task["nextAt"]
                    .as_i64()
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .ok_or_else(|| Error::bad("Invalid schedule time"))?;
                let data = json!({"id":task["id"],"state":"paused",
                    "nextAt":next.to_rfc3339_opts(chrono::SecondsFormat::Millis,true),
                    "message":"任务已保存，请在定时任务页启用。"});
                json!({"content":data.to_string()})
            }
            // In particular, a desktop request cannot make the web process
            // run its shell, edit its own files, or read a server path.
            _ => failure(format!("{name} must run on bore-host.")),
        };
        Ok(Dispatch::Done(result))
    }

    async fn planning(
        &self,
        name: &str,
        id: &str,
        args: &Value,
        mode: &str,
    ) -> Result<Value, Error> {
        let ctx = &self.ctx;
        let mut prepared =
            crate::planning::prepare(&ctx.s, &ctx.uid, json!({"name":name,"id":id,"input":args}))
                .await?;
        if let Some(result) = prepared.get("result") {
            if !self.permissions.child && prepared["control"].is_object() {
                ctx.emit("control", prepared["control"].clone()).await?;
            }
            return Ok(result.clone());
        }
        if ctx.hermes || self.permissions.child || ctx.run_id.is_empty() {
            return Ok(failure("User interaction is unavailable for this turn."));
        }
        let kind = prepared["control"]["interaction"]["type"].clone();
        ctx.emit("control", prepared["control"].take()).await?;
        let decision = crate::gateway::runs::interaction(
            &ctx.s,
            &ctx.uid,
            json!({
                "token":ctx.token,"chatId":ctx.chat,"runId":ctx.run_id,
                "interaction":{"kind":kind,"toolName":name,"toolUseId":id,"input":prepared["input"]}
            }),
        )
        .await?;
        Ok(interaction_result(name, mode, &kind, decision))
    }
}

fn interaction_result(name: &str, mode: &str, kind: &Value, mut decision: Value) -> Value {
    let mut result = decision["toolResult"].take();
    if !result["content"].is_string() {
        result = failure("User interaction was cancelled before a response was received.");
    }
    result["pendingInteraction"] = json!(true);
    result["approved"] = json!(
        mode == "plan"
            && name == "ExitPlanMode"
            && kind == "plan_approval"
            && decision["decision"] == "approve"
            && result["isError"] != true
    );
    result
}

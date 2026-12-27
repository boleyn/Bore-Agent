//! Drive the versioned host protocol. Workspaces can request a tool call,
//! but only a verified interaction at the gateway can grant execution.
use super::{
    inference::Inference,
    knowledge::Skills,
    tools::{Dispatch, Tools},
    workspace::Workspace,
    *,
};
use uuid::Uuid;

pub(super) struct Turn<'a> {
    pub ctx: &'a Context,
    pub prepared: &'a Value,
    pub ws: &'a Workspace,
    pub tools: Tools,
    pub skills: Skills,
    pub mode: String,
    pub goal: Value,
    pub children: Vec<String>,
    pub child: bool,
}

fn parallel<'a>(frame: &'a Value, mode: &str) -> Result<&'a [Value], Error> {
    frame["calls"]
        .as_array()
        .filter(|list| {
            list.len() == 2
                && list.iter().all(|call| {
                    let args = &call["input"]["arguments"];
                    call["name"] == "call_dynamic_tool"
                        && call["input"]["tool_name"] == "Agent"
                        && args.is_object()
                        && args["background"] != true
                        && (mode == "plan"
                            || matches!(args["subagent_type"].as_str(), Some("review" | "explore")))
                })
        })
        .map(Vec::as_slice)
        .ok_or_else(|| Error::bad("无效的并行工具请求"))
}

fn plan_progress(data: &Value) -> Option<Value> {
    let item = &data["interaction"];
    (item["type"]=="plan_progress"&&item["requestId"].is_string()&&item["payload"]["plan"].is_array())
        .then(||json!({"interaction":{"type":"plan_progress","requestId":item["requestId"],"payload":item["payload"]}}))
}

fn valid_result(result: &Value, mode: &str) -> bool {
    result["permissionMode"] == mode
        && result["runUsage"].is_object()
        && result["messages"].is_array()
        && result["assistantBlocks"].is_array()
}

impl Turn<'_> {
    pub async fn files(&self, changes: &Value) -> Result<(), Error> {
        let files = chat::file_event(self.prepared, changes);
        if files.as_object().is_some_and(|m| !m.is_empty()) {
            self.ctx
                .emit(
                    "stream_event",
                    json!({"subtype":"files_updated","files":files}),
                )
                .await?;
        }
        Ok(())
    }
    async fn changed(&self, paths: &Value) -> Result<(), Error> {
        if !self.child && paths.is_array() {
            self.files(&self.ws.changes(Some(paths)).await?).await?;
        }
        Ok(())
    }

    async fn events(&self, events: &Value) -> Result<(), Error> {
        for event in events.as_array().into_iter().flatten() {
            let data = &event["data"];
            match event["event"].as_str() {
                Some("stream_event")
                    if matches!(
                        data["subtype"].as_str(),
                        Some(
                            "text_delta"
                                | "thinking_delta"
                                | "tool_use_start"
                                | "tool_use_delta"
                                | "tool_result"
                                | "agent_tool_use_start"
                                | "agent_tool_use_delta"
                                | "agent_tool_result"
                                | "compact_boundary"
                        )
                    ) =>
                {
                    self.ctx.emit("stream_event", data.clone()).await?
                }
                Some("status") if data["phase"] == "host_files" => {
                    self.changed(&data["paths"]).await?
                }
                Some("status")
                    if data["text"] == "token_budget"
                        || matches!(
                            data["phase"].as_str(),
                            Some("context_usage" | "session_summary" | "mode_changed")
                        ) =>
                {
                    self.ctx.emit("status", data.clone()).await?
                }
                Some("control") if !self.child => {
                    if let Some(progress) = plan_progress(data) {
                        self.ctx.emit("control", progress).await?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn delegate(&self, args: &Value, id: &str) -> Result<Value, Error> {
        if self.child {
            return Err(Error::bad("Nested delegation is disabled."));
        }
        let prompt = param(args, "prompt")?;
        let role = match args["subagent_type"].as_str() {
            Some(r @ ("explore" | "review")) => r,
            _ if self.mode == "plan" => "explore",
            _ => "general-purpose",
        };
        let p = self.prepared;
        let messages = json!([{"role":"user","content":prompt}]);
        let child = json!({
            "role":role,"permissionMode":if role=="general-purpose"{self.mode.as_str()}else{"plan"},
            "parentToolUseId":id,"messages":messages,"currentMessages":messages,
            "target":{"kind":p["target"]["kind"],"workspace":p["target"]["workspace"]},
            "sandboxKind":p["sandboxKind"],"projectFiles":{},"selectedSkills":p["selectedSkills"],
            "reasoningEffort":p["reasoningEffort"]
        });
        if args["background"] == true {
            if !self.ws.cloud {
                return Err(Error::bad(
                    "This connector has a single host. Use background=false.",
                ));
            }
            let task = background::launch(self.ctx, child, prompt).await?;
            return Ok(json!({"taskId":task["id"],"content":task.to_string()}));
        }
        self.ctx.emit("stream_event",json!({"subtype":"agent_start","id":id,"agent_type":role,"prompt":prompt,"description":args["description"]})).await?;
        session::child(self.ctx, &child, Some(self.ws)).await
    }

    async fn local(&mut self, name: &str, args: &Value, id: &str) -> Result<Value, Error> {
        match name {
            "Agent" => {
                let mut reply = self.delegate(args, id).await?;
                if let Some(task) = reply["taskId"].as_str() {
                    self.children.push(task.to_owned());
                    reply.as_object_mut().unwrap().remove("taskId");
                }
                Ok(reply)
            }
            "AgentTask" if !self.child => {
                let action = param(args, "action")?;
                let id = if action == "list" {
                    ""
                } else {
                    param(args, "id")?
                };
                let task = background::lookup(self.ctx, action, id).await?;
                Ok(json!({"content":task.to_string()}))
            }
            "Skill" => self.skills.invoke(args),
            "DeviceBash" | "LocalBrowser" => {
                let output = self.ws.device(name, args, id).await?;
                Ok(
                    json!({"content":output["content"],"isError":output["isError"]==true,"changedPaths":output["changedPaths"]}),
                )
            }
            "update_goal" if self.goal.is_object() && !self.child => {
                let status = param(args, "status")?;
                let evidence = param(args, "evidence")?.trim();
                if !matches!(status, "blocked" | "complete") || evidence.is_empty() {
                    return Err(Error::bad("Parent verification required."));
                }
                let next =
                    json!({"status":status,"objective":self.goal["objective"],"evidence":evidence});
                session::persist(self.ctx, self.prepared, &next).await?;
                self.goal = next;
                Ok(
                    json!({"content":"Goal status saved. Report the outcome in the user's language."}),
                )
            }
            _ => Err(Error::bad("Tool unavailable in this context.")),
        }
    }

    async fn tool(&mut self, frame: &Value) -> Result<Value, Error> {
        let result = match self.tools.dispatch(frame, &self.mode).await? {
            Dispatch::PlanApproved(output) => {
                self.mode = "default".into();
                output
            }
            Dispatch::Done(output) => output,
            Dispatch::Delegate { name, args } => self
                .local(&name, &args, param(frame, "id")?)
                .await
                .unwrap_or_else(failure),
        };
        self.changed(&result["changedPaths"]).await?;
        Ok(result)
    }

    async fn research(&self, frame: &Value) -> Result<Value, Error> {
        match self.tools.dispatch(frame, &self.mode).await? {
            Dispatch::Delegate { name, args } if name == "Agent" && args["background"] != true => {
                Ok(self
                    .delegate(&args, param(frame, "id")?)
                    .await
                    .unwrap_or_else(failure))
            }
            Dispatch::Done(err) if err["isError"] == true => Ok(err),
            _ => Err(Error::bad("无效的子任务请求")),
        }
    }

    pub async fn drive(&mut self, start: Value) -> Result<Value, Error> {
        let id = Uuid::new_v4().to_string();
        if !self.child {
            self.ctx.emit("status",json!({"phase":"host_connected","kind":self.prepared["sandboxKind"],"runtime":if self.ws.cloud{"hermes"}else{"bore-host"}})).await?;
        }
        let mut inference = Inference::default();
        let mut response = self
            .ws
            .exchange(json!({"op":"start","runId":id,"frame":start}))
            .await?;
        loop {
            self.events(&response["events"]).await?;
            let frame = match response["type"].as_str() {
                Some("done") if valid_result(&response["result"], &self.mode) => {
                    return Ok(response["result"].take());
                }
                Some("error") => return Err(Error::bad("工作区智能体运行失败")),
                Some("model" | "more") => {
                    inference
                        .next(
                            self.ctx,
                            &start,
                            &response,
                            self.tools.schemas(&self.mode),
                            &self.mode,
                        )
                        .await?
                }
                Some("poll") => Value::Null,
                Some("tool") => self.tool(&response).await?,
                Some("parallel") if !self.child => {
                    let calls = parallel(&response, &self.mode)?;
                    let (a, b) =
                        tokio::try_join!(self.research(&calls[0]), self.research(&calls[1]))?;
                    json!({"results":[a,b]})
                }
                _ => return Err(Error::bad("工作区返回了无效的响应")),
            };
            response = self
                .ws
                .exchange(json!({"op":"next","runId":id,"frame":frame}))
                .await?;
        }
    }
}

fn failure(e: Error) -> Value {
    json!({"content":e.1,"isError":true})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_cannot_grant_execution() {
        let mut control =
            json!({"interaction":{"type":"plan_approval","requestId":"1","payload":{"plan":[]}}});
        assert!(plan_progress(&control).is_none());
        control["interaction"]["type"] = json!("plan_progress");
        control["interaction"]["decision"] = json!("approve");
        assert!(
            plan_progress(&control).unwrap()["interaction"]
                .get("decision")
                .is_none()
        );
        assert!(!valid_result(
            &json!({"permissionMode":"default","runUsage":{},"messages":[],"assistantBlocks":[]}),
            "plan"
        ));
    }
    #[test]
    fn parallel_batches_are_limited_to_foreground_research() {
        let call = json!({"name":"call_dynamic_tool","input":{"tool_name":"Agent","arguments":{"subagent_type":"explore"}}});
        let mut request = json!({"calls":[call,call]});
        assert!(parallel(&request, "default").is_ok());
        request["calls"][0]["input"]["arguments"]["subagent_type"] = json!("general-purpose");
        assert!(parallel(&request, "default").is_err());
        assert!(parallel(&request, "plan").is_ok());
        request["calls"][1]["input"]["arguments"]["background"] = json!(true);
        assert!(parallel(&request, "plan").is_err());
    }
}

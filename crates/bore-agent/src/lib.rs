//! The inference and tool loop runs on the machine that owns the workspace.
//! A connector supplies only the model, event sink and policy-checked tools.
pub use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::mpsc;
pub mod catalog;
mod checkpoint;
mod context;
pub mod mcp;
mod model;
pub mod planning;
pub mod skills;
mod turn;

pub use context::groups as conversation_groups;
pub use model::{Events as ModelEvents, model_stream, openai};
pub use turn::{parent_only_tool, run};

/// Each item is an OpenAI-compatible chat.completion.chunk. Close on normal
/// completion and send Err on transport failure, including a truncated stream.
pub type ModelStream = mpsc::Receiver<Result<Value, String>>;

#[derive(serde::Serialize)]
pub struct ToolCall<'a> {
    pub name: &'a str,
    pub id: &'a str,
    pub input: &'a Value,
    pub mode: &'a str,
}

#[async_trait]
pub trait Host: Send + Sync {
    async fn emit(&self, event: &str, data: Value) -> Result<(), String>;
    /// Return {content: string, isError?: bool, approved?: bool, pendingInteraction?: bool}.
    /// Delegated Agent calls can also report runUsage: {calls, totalTokens}.
    /// A tool error goes back to the model for correction; a transport failure
    /// aborts the run, since repeating a mutation would be unsafe.
    async fn tool(&self, name: &str, id: &str, input: Value, mode: &str) -> Result<Value, String>;
    /// Adjacent read-only Agent calls may run together. Results must be in
    /// request order, with individual failures returned as tool observations.
    async fn tools(&self, calls: &[ToolCall<'_>]) -> Result<Vec<Value>, String> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            results.push(
                self.tool(call.name, call.id, call.input.clone(), call.mode)
                    .await?,
            );
        }
        Ok(results)
    }
    async fn model(&self, body: Value) -> Result<ModelStream, String>;
    /// Save private observations on the execution host, returning a readable path.
    async fn archive(&self, _text: String) -> Result<String, String> {
        Err("context_archive_unavailable".into())
    }
}

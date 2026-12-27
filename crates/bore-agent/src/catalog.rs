//! Discovery for one approved tool snapshot. The host handles lexical search
//! and local MCP plugins. Remote MCP sources and optional embeddings are
//! resolved via the authenticated gateway without sharing its credentials.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::LazyLock};

mod lexical;

pub fn definitions() -> Vec<Value> {
    serde_json::from_str(include_str!("definitions.json")).expect("invalid tool manifest")
}

#[derive(Deserialize)]
struct Disclosure {
    core: Vec<String>,
    search: Value,
    invoke: Value,
}

static DISCLOSURE: LazyLock<Disclosure> = LazyLock::new(|| {
    serde_json::from_str(include_str!("disclosure.json"))
        .expect("invalid built-in tool definitions")
});

#[derive(Deserialize, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Tool {
    name: String,
    toolset: String,
    description: String,
    parameters: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    instruction_skills: Vec<String>,
}

impl Tool {
    fn core(&self) -> bool {
        DISCLOSURE.core.contains(&self.name)
    }

    fn document(&self) -> String {
        let mut text = format!("{} {} {}", self.name, self.toolset, self.description);
        if let Some(fields) = self.parameters["properties"].as_object() {
            for key in fields.keys() {
                text.push(' ');
                text.push_str(key);
            }
        }
        text
    }
}

#[derive(Clone, Deserialize, Debug, Serialize)]
struct Source {
    id: String,
    label: String,
}

impl Source {
    fn owns(&self, name: &str) -> bool {
        name.strip_prefix("mcp__")
            .and_then(|rest| rest.strip_prefix(&self.id))
            .and_then(|rest| rest.strip_prefix("__"))
            .is_some_and(|rest| !rest.is_empty())
    }
}

#[derive(Deserialize, Debug)]
pub struct Catalog {
    tools: Vec<Tool>,
    #[serde(default)]
    sources: Vec<Source>,
    #[serde(default)]
    cloud: bool,
    #[serde(default)]
    semantic: bool,
}

#[derive(Deserialize)]
struct Query<'a> {
    query: &'a str,
    #[serde(default)]
    toolset: &'a str,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    5
}

fn result(reply: Value) -> Value {
    json!({"content":reply.to_string()})
}

impl Catalog {
    /// Legacy standalone clients omit this field and send direct tool schemas.
    pub fn from_value(value: &Value) -> Option<Self> {
        Self::deserialize(value).ok()
    }

    /// Called on the actual tool name, after unpacking call_dynamic_tool.
    /// Each MCP handler additionally checks the discovered tool list.
    pub fn allows(&self, name: &str) -> bool {
        match name {
            "" | "call_dynamic_tool" => false,
            "search_tools" => true,
            _ if name.starts_with("mcp__") => self.sources.iter().any(|source| source.owns(name)),
            _ => self.tools.iter().any(|t| t.name == name),
        }
    }

    /// The model sees a stable set of schemas even after a search.
    pub fn schemas(&self) -> Value {
        let mut schemas: Vec<_> = self
            .tools
            .iter()
            .filter(|tool| tool.core())
            .map(|tool| {
                let mut description = tool.description.clone();
                if !tool.instruction_skills.is_empty() {
                    let load = if self.cloud { "skill_view" } else { "Skill" };
                    let skills = tool.instruction_skills.join(", ");
                    description += &format!(
                        " Before use, load these instruction skills with {load}: {skills}."
                    );
                }
                json!({"type":"function","function":{
                    "name":tool.name,"description":description,"parameters":tool.parameters
                }})
            })
            .collect();
        for tool in [&DISCLOSURE.search, &DISCLOSURE.invoke] {
            schemas.push(json!({"type":"function","function":tool}));
        }
        Value::Array(schemas)
    }

    fn source(&self, query: &Query<'_>) -> Option<&Source> {
        // Labels are user-defined. A label matching a different plugin's ID
        // must never redirect an explicit request to a different process.
        let toolset = query.toolset.trim();
        if let Some(source) = self.sources.iter().find(|s| s.id == toolset) {
            return Some(source);
        }
        if let Some(source) = self.sources.iter().find(|s| s.owns(query.query.trim())) {
            return Some(source);
        }
        if toolset.is_empty() {
            return None;
        }
        let label = toolset.to_lowercase();
        self.sources
            .iter()
            .find(|s| s.label.to_lowercase() == label)
    }

    /// Scope a request before a host opens any local plugin process.
    pub fn source_id(&self, args: &Value) -> Option<&str> {
        let query = Query::deserialize(args).ok()?;
        if !(1..=5).contains(&query.limit) {
            return None;
        }
        self.source(&query).map(|source| source.id.as_str())
    }

    /// Only descriptions from the selected source may enter this search.
    /// Metadata from a local stdio process is never sent to a vector service.
    pub fn source_result(&self, args: &Value, id: &str, tools: Vec<Value>) -> Value {
        if let Ok(query) = Query::deserialize(args)
            && let Some(source) = self.source(&query)
            && source.id == id
        {
            let scoped = Self {
                sources: vec![source.clone()],
                tools: tools
                    .into_iter()
                    .filter_map(|v| serde_json::from_value::<Tool>(v).ok())
                    .filter(|t| t.toolset == "mcp" && source.owns(&t.name))
                    .collect(),
                cloud: self.cloud,
                semantic: false,
            };
            match scoped.search(args, true) {
                Search::Ready(answer) => return answer,
                Search::Ranked(ranking) => return ranking.finish(&[]),
                Search::Remote(_) => {}
            }
        }
        json!({"content":"Plugin source unavailable.","isError":true})
    }

    /// None means the gateway must resolve an enabled remote source
    /// or use the optional embedding service. Invalid requests fail locally.
    pub fn local(&self, args: &Value) -> Option<Value> {
        let search = self.search(args, false);
        match search {
            Search::Ready(answer) => Some(answer),
            Search::Ranked(ranking) if !ranking.requires_embeddings() => Some(ranking.finish(&[])),
            _ => None,
        }
    }

    /// An explicit MCP selector asks the worker to load that source once,
    /// then repeat the search with its permission-filtered tools.
    pub fn search<'a>(&'a self, args: &'a Value, loaded: bool) -> Search<'a> {
        let Ok(query) = Query::deserialize(args) else {
            return Search::Ready(
                json!({"isError":true,"content":"Invalid arguments for search_tools. Expected a query string, optional toolset and a limit of 1 to 5."}),
            );
        };
        if !(1..=5).contains(&query.limit) {
            return Search::Ready(
                json!({"isError":true,"content":"Invalid arguments for search_tools. Limit must be an integer from 1 to 5."}),
            );
        }
        let source = self.source(&query);
        if !loaded && let Some(s) = source {
            return Search::Remote(&s.id);
        }
        let candidates = self.tools.iter().filter(|t| !t.core());
        let text = query.query.trim();
        if text.is_empty() && query.toolset.is_empty() {
            let mut groups = BTreeMap::new();
            for t in candidates {
                *groups.entry(&t.toolset).or_insert(0usize) += 1;
            }
            let capabilities: Vec<_> = groups
                .into_iter()
                .map(|(name, count)| json!({"name":name,"count":count}))
                .collect();
            return Search::Ready(result(
                json!({"sources":self.sources,"capabilities":capabilities}),
            ));
        }
        let tools: Vec<_> = candidates
            .filter(|t| match source {
                Some(s) => t.toolset == "mcp" && s.owns(&t.name),
                None => query.toolset.is_empty() || t.toolset == query.toolset,
            })
            .collect();
        let order = if text.is_empty() {
            (0..tools.len()).collect()
        } else {
            lexical::rank(&tools, text)
        };
        let exact = order
            .first()
            .is_some_and(|&i| tools[i].name.eq_ignore_ascii_case(text));
        let semantic = self.semantic && !exact && !tools.is_empty() && !text.is_empty();
        Search::Ranked(Ranking {
            tools,
            order,
            semantic,
            query: text,
            limit: query.limit,
            sources: if source.is_none() { &self.sources } else { &[] },
        })
    }
}

pub enum Search<'a> {
    Ready(Value),
    Ranked(Ranking<'a>),
    Remote(&'a str),
}

pub struct Ranking<'a> {
    tools: Vec<&'a Tool>,
    order: Vec<usize>,
    sources: &'a [Source],
    limit: usize,
    pub query: &'a str,
    semantic: bool,
}

impl Ranking<'_> {
    pub fn requires_embeddings(&self) -> bool {
        self.semantic
    }

    /// Candidate summaries only, no execution results or instruction bodies.
    pub fn documents(&self) -> Vec<String> {
        self.tools
            .iter()
            .map(|tool| tool.document().chars().take(2000).collect())
            .collect()
    }

    pub fn finish(self, semantic: &[usize]) -> Value {
        let order = if semantic.is_empty() {
            self.order
        } else {
            // Reciprocal rank fusion. Stable sort preserves lexical order on ties.
            let mut scores = vec![0.0_f64; self.tools.len()];
            let mut fused = Vec::new();
            for list in [&self.order[..], semantic] {
                for (i, &index) in list.iter().take(50).enumerate() {
                    if let Some(score) = scores.get_mut(index) {
                        if *score == 0.0 {
                            fused.push(index)
                        }
                        *score += 1.0 / (61 + i) as f64;
                    }
                }
            }
            fused.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
            fused
        };
        let matches: Vec<_> = order
            .iter()
            .take(self.limit)
            .map(|&i| self.tools[i])
            .collect();
        let mut reply = json!({"matches":matches,"total":order.len()});
        if !self.sources.is_empty() {
            reply["sources"] = json!(self.sources)
        }
        result(reply)
    }
}

#[cfg(test)]
mod tests;

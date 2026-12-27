//! Compile the immutable manifests once. A per-turn snapshot exposes only
//! model-facing fields, keeping grants and read-only policy on the server.
use super::{Catalog, Error, Value, json};
use jsonschema::{Draft, Validator};
use std::{collections::HashSet, sync::LazyLock};

struct Definition {
    schema: Value,
    validator: Validator,
    read_only: bool,
}

static DEFINITIONS: LazyLock<Vec<Definition>> = LazyLock::new(|| {
    let mut all: Vec<Value> =
        serde_json::from_str(include_str!("definitions.json")).expect("invalid tool manifest");
    let mut device = all
        .iter()
        .find(|tool| tool["name"] == "Bash")
        .unwrap()
        .clone();
    device["name"] = json!("DeviceBash");
    all.push(device);
    // Draft-7 contract for the desktop browser connector. Repeated
    // action schemas in a batch are local refs, never fetched from the web.
    let browser: Value =
        serde_json::from_str(include_str!("browser.json")).expect("invalid browser manifest");
    all.push(json!({
        "name":"LocalBrowser", "toolset":"browser","parameters":browser,
        "description":"Operate the browser on the local computer selected by the user. Use the dedicated window by default. Use sharedTab only when the user wants to use an existing Chrome or Edge tab, and ask them to share that tab via the AI Studio extension. Start with navigate or snapshot. Use fresh snapshot refs to interact with controls; use extract for page content or tables."
    }));
    all.into_iter()
        .map(|mut schema| {
            let read_only =
                schema.as_object_mut().unwrap().remove("readOnly") == Some(Value::Bool(true));
            let validator = jsonschema::options()
                .with_draft(Draft::Draft7)
                .should_validate_formats(false)
                .build(&schema["parameters"])
                .expect("invalid built-in tool schema");
            Definition {
                schema,
                validator,
                read_only,
            }
        })
        .collect()
});

pub(super) struct Permissions {
    disabled: HashSet<String>,
    pub(super) sources: Vec<Value>,
    pub(super) child: bool,
    cloud: bool,
    browser: bool,
    device: Option<&'static str>,
}

fn configured(name: &str) -> bool {
    std::env::var(name).is_ok_and(|s| !s.trim().is_empty())
}

impl Permissions {
    pub(super) fn new(
        prepared: &Value,
        runtime: &Value,
        profile: &Value,
        cloud: bool,
        child: bool,
    ) -> Self {
        let mut disabled: HashSet<_> = runtime["policy"]["disabled"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if profile["memoryEnabled"] != true {
            disabled.insert("memory".into());
        }
        let access = &prepared["deviceAccess"];
        let device = match access["kind"].as_str() {
            Some("connector") => Some(
                "Run a command on the additional local computer selected by the user, starting in its authorized directory. Paths and output are relative to that device. Use Bash and file tools for the project workspace.",
            ),
            Some("remote-vm") => Some(
                "Run a command on the user's cloud computer outside the project workspace. Use Bash and file tools for the project workspace.",
            ),
            _ => None,
        };
        let local = if access.is_null() {
            &prepared["connector"]
        } else {
            access
        };
        let browser = local["deviceId"].is_string() && local["grantId"].is_string();
        let sources = if child || disabled.contains("mcp") {
            Vec::new()
        } else {
            runtime["mcp"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let id = s["name"].as_str().filter(|s| !s.is_empty())?;
                    let label = s["displayName"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(id);
                    Some(json!({"id":id,"label":label}))
                })
                .collect()
        };
        Self {
            disabled,
            sources,
            child,
            cloud,
            browser,
            device,
        }
    }

    pub(super) fn enabled(&self, id: &str) -> bool {
        !self.disabled.contains(id)
    }

    fn allowed(&self, def: &Definition, mode: &str) -> bool {
        let group = def.schema["toolset"].as_str().unwrap();
        let name = def.schema["name"].as_str().unwrap();
        let plugin = if group == "site" {
            "site-connections"
        } else {
            group
        };
        if !self.enabled(plugin) || (mode == "plan" && !def.read_only) {
            return false;
        }
        if self.child {
            if mode == "plan"
                && !matches!(name, "Read" | "Glob" | "Grep" | "WebSearch" | "WebFetch")
            {
                return false;
            }
            if bore_agent::parent_only_tool(name)
                || matches!(plugin, "library-spaces" | "site-connections" | "schedules")
            {
                return false;
            }
        }
        match name {
            "Memory" | "Skill" => !self.cloud,
            "session_search" => self.cloud,
            "ExitPlanMode" => mode == "plan",
            "update_goal" => mode == "goal",
            "WebSearch" => configured("WEB_SEARCH_API_URL"),
            "LocalBrowser" => self.browser,
            "DeviceBash" => self.device.is_some(),
            _ => true,
        }
    }

    pub(super) fn snapshot(&self, mode: &str) -> Snapshot {
        let allowed: Vec<_> = DEFINITIONS
            .iter()
            .filter(|def| self.allowed(def, mode))
            .collect();
        let tools: Vec<_> = allowed
            .iter()
            .map(|def| {
                let mut schema = def.schema.clone();
                if schema["name"] == "DeviceBash" {
                    schema["description"] = json!(self.device);
                }
                schema
            })
            .collect();
        let catalog = json!({"sources":self.sources,"tools":tools,"cloud":self.cloud,
            "semantic":configured("BORE_TOOL_EMBEDDINGS_URL") && configured("BORE_TOOL_EMBEDDINGS_MODEL")});
        let schemas = Catalog::from_value(&catalog)
            .expect("invalid tool catalog")
            .schemas();
        Snapshot {
            catalog,
            schemas,
            allowed,
            plan: mode == "plan",
        }
    }
}

pub(super) struct Snapshot {
    pub(super) catalog: Value,
    pub(super) schemas: Value,
    pub(super) plan: bool,
    allowed: Vec<&'static Definition>,
}

impl Snapshot {
    pub(super) fn host_tools(&self) -> Vec<&'static str> {
        self.allowed
            .iter()
            .filter_map(|def| {
                let tool = &def.schema;
                if tool["toolset"] == "file" || tool["name"] == "Bash" {
                    tool["name"].as_str()
                } else {
                    None
                }
            })
            .collect()
    }

    pub(super) fn unpack<'a>(
        &self,
        outer: &'a str,
        input: &'a Value,
    ) -> Result<(&'a str, &'a Value), Error> {
        if !self
            .schemas
            .as_array()
            .unwrap()
            .iter()
            .any(|schema| schema["function"]["name"] == outer)
        {
            return Err(Error::bad(
                "Unknown or disabled tool. Use search_tools and call_dynamic_tool.",
            ));
        }
        if outer != "call_dynamic_tool" {
            return Ok((outer, input));
        }
        let name = crate::param(input, "tool_name")?;
        if matches!(name, "call_dynamic_tool" | "search_tools") || !input["arguments"].is_object() {
            return Err(Error::bad(
                "Expected an available tool and its JSON arguments.",
            ));
        }
        Ok((name, &input["arguments"]))
    }

    pub(super) fn validated(&self, name: &str, args: &Value) -> Result<&'static str, Error> {
        let def = self
            .allowed
            .iter()
            .find(|def| def.schema["name"] == name)
            .ok_or_else(|| {
                Error::bad("Unknown or disabled tool for this mode. Search for an available tool.")
            })?;
        if !def.validator.is_valid(args)
            || (name == "LocalBrowser" && !valid_browser(&args["operation"]))
        {
            return Err(Error::bad(format!(
                "Invalid arguments for {name}. Check the tool schema and retry."
            )));
        }
        Ok(def.schema["name"].as_str().unwrap())
    }
}

// Refinements that JSON Schema does not express: credential-free browser
// navigation and unique form refs, including each action of a batch.
fn valid_browser(op: &Value) -> bool {
    if let Some(actions) = op["actions"].as_array() {
        return actions.iter().all(valid_browser);
    }
    if let Some(raw) = op["url"].as_str() {
        return url::Url::parse(raw).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
        });
    }
    if let Some(fields) = op["fields"].as_array() {
        let mut refs = HashSet::new();
        return fields
            .iter()
            .all(|field| refs.insert(field["ref"].as_str()));
    }
    true
}

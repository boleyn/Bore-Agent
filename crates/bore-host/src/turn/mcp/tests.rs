use super::*;
use crate::turn::Bridge;
use bore_agent::Host;
use std::{
    collections::HashSet,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;
use tokio::sync::mpsc;

const SCRIPT: &str = r#"import json, os, sys, time
def reply(data):
    print(json.dumps({"jsonrpc":"2.0", **data}), flush=True)
with open("started", "a") as f:
    print(os.getpid(),file=f)
for line in sys.stdin:
    req=json.loads(line)
    method=req.get("method")
    if not method or "id" not in req: continue
    if method=="initialize":
        reply({"method":"ping","id":"ping1"})
        reply({"method":"notifications/message","params":{}})
        result={"protocolVersion":req["params"]["protocolVersion"],"capabilities":{"tools":{}}}
    elif method=="tools/list":
        if req["params"].get("cursor")!="next":
            result={"tools":[],"nextCursor":"next"}
        else:
            result={"tools":[{"name":"echo","description":"Echo input","inputSchema":{"type":"object","required":["msg"]}}]}
    else:
        assert method=="tools/call"
        params=req["params"]
        assert params["name"]=="echo"
        msg=params["arguments"]["msg"]
        with open("calls","a") as f: print(msg,file=f)
        if msg=="bad":
            print("private-stderr",file=sys.stderr)
            print("not-json")
            break
        if msg=="sleep": time.sleep(30)
        assert os.getcwd()==os.getenv("HOME")
        assert os.getenv("BORE_PROJECT_ROOT")==os.path.join(os.getcwd(),"project")
        assert os.getenv("LOCAL_SETTING")=="local-only"
        assert not any(k in os.environ for k in ["CARGO_HOME","BORE_MODEL_KEY","AGENT_SANDBOX_EXEC_TOKEN"])
        result={"content":[{"type":"text","text":msg}]}
    reply({"id":req["id"],"result":result})
"#;

fn setup() -> (TempDir, Workspace, Value) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let project = home.join("project");
    fs::create_dir(&project).unwrap();
    let config = home.join(".config/bore");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("service.py"), SCRIPT).unwrap();
    let conf = json!({"mcpServers":{
        "sample":{"command":"python3","args":["-I","-u",config.join("service.py")],"env":{"LOCAL_SETTING":"local-only"}},
        "off":{"command":"unused","disabled":true}
    }});
    fs::write(config.join("mcp.json"), conf.to_string()).unwrap();
    let ws = Workspace::new(project, Some(home), true).unwrap();
    let input = json!({"catalog":{"tools":[{"name":"update_plan","toolset":"plan","description":"","parameters":{"type":"object"}}],"sources":[]},
        "permissionMode":"default","hostMcp":true,"systemPrompt":"Example"});
    (dir, ws, input)
}

fn host(ws: Workspace, input: &mut Value) -> Bridge {
    let (tx, _) = mpsc::channel(10);
    let mut bridge = Bridge::new(ws, HashSet::new(), tx, None);
    bridge.prepare(input).unwrap();
    bridge
}

fn dynamic(msg: &str) -> Value {
    json!({"tool_name":"mcp__host-sample__echo","arguments":{"msg":msg}})
}

#[tokio::test]
async fn lazy_lookup_invocation_and_progress_stay_on_the_host() {
    let (dir, ws, mut input) = setup();
    let (tx, mut events) = mpsc::channel(8);
    let mut bridge = Bridge::new(ws, HashSet::new(), tx, None);
    bridge.prepare(&mut input).unwrap();
    assert!(
        input["systemPrompt"]
            .as_str()
            .unwrap()
            .contains("host-sample")
    );
    assert!(input.get("catalog").is_none() && input.get("hostMcp").is_none());
    let sources = bridge
        .tool("search_tools", "1", json!({"query":""}), "default")
        .await
        .unwrap();
    assert!(sources.to_string().contains("host-sample"));
    assert!(!sources.to_string().contains("host-off"));
    assert!(!dir.path().join("started").exists());
    let tools = bridge
        .tool(
            "search_tools",
            "2",
            json!({"query":"","toolset":"host-sample"}),
            "default",
        )
        .await
        .unwrap();
    assert!(
        tools.to_string().contains("mcp__host-sample__echo"),
        "{tools}"
    );
    for value in [&tools, &input, &sources] {
        assert!(
            !value.to_string().contains("local-only") && !value.to_string().contains("service.py")
        );
    }
    for bad in [
        json!({"tool_name":"mcp__host-sample__echo","arguments":{}}),
        json!({"tool_name":"mcp__host-sample__other","arguments":{}}),
        json!({"tool_name":"call_dynamic_tool","arguments":dynamic("hidden")}),
    ] {
        assert_eq!(
            bridge
                .tool("call_dynamic_tool", "3", bad, "default")
                .await
                .unwrap()["isError"],
            true
        );
    }
    let called = bridge
        .tool("call_dynamic_tool", "4", dynamic("你好"), "default")
        .await
        .unwrap();
    assert_eq!(called["content"], "你好", "{called}");
    assert_eq!(
        fs::read_to_string(dir.path().join("started"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("calls")).unwrap(),
        "你好\n"
    );
    assert!(events.try_recv().is_err());
    let plan = json!({"plan":[{"step":"Check","status":"completed"}]});
    bridge
        .tool(
            "call_dynamic_tool",
            "5",
            json!({"tool_name":"update_plan","arguments":plan}),
            "default",
        )
        .await
        .unwrap();
    let (frame, response) = events.try_recv().unwrap();
    assert!(response.is_none());
    assert_eq!(frame["event"], "control");
    assert_eq!(frame["data"]["interaction"]["payload"], plan);
}

#[tokio::test]
async fn host_policy_is_enforced_before_any_process_starts() {
    let (dir, ws, input) = setup();
    for mode in ["disabled", "plan", "child", "no-exec"] {
        let (mut ws, mut input) = (ws.clone(), input.clone());
        match mode {
            "plan" => {
                input["permissionMode"] = json!("plan");
                input["executionCatalog"] = input["catalog"].clone();
            }
            "child" => input["isSubagent"] = json!(true),
            "no-exec" => ws.allow_exec = false,
            _ => input["hostMcp"] = json!(false),
        }
        let bridge = host(ws, &mut input);
        assert!(
            !input["systemPrompt"]
                .as_str()
                .unwrap()
                .contains("host-sample")
        );
        let result = bridge
            .tool(
                "call_dynamic_tool",
                "1",
                dynamic("no"),
                input["permissionMode"].as_str().unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(result["isError"], true);
        assert!(!dir.path().join("started").exists());
        if mode == "plan" {
            assert!(
                input["executionPrompt"]
                    .as_str()
                    .unwrap()
                    .contains("host-sample")
            );
        }
    }
}

#[test]
fn rejects_redirected_configs_and_untrusted_files() {
    let (dir, ws, input) = setup();
    let file = dir.path().join(".config/bore/mcp.json");
    let untrusted = ws.root.join("mcp.json");
    fs::rename(&file, &untrusted).unwrap();
    assert!(Plugins::read(&ws, &input["catalog"]).unwrap().0.is_empty());
    symlink(&untrusted, &file).unwrap();
    assert!(Plugins::read(&ws, &input["catalog"]).is_err());
    fs::remove_file(&file).unwrap();
    fs::copy(&untrusted, &file).unwrap();
    assert!(Plugins::read(&ws, &json!({"sources":[{"id":"host-sample"}]})).is_err());
    let contents = fs::read(&file).unwrap();
    for name in ["duplicate", "other_", "a__b", "../sample"] {
        let mut example = json!({"mcpServers":{"Duplicate":{"command":"python3"}}});
        example["mcpServers"][name] = json!({"command":"python3"});
        fs::write(&file, example.to_string()).unwrap();
        assert!(Plugins::read(&ws, &input["catalog"]).is_err());
    }
    fs::write(&file, contents).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(Plugins::read(&ws, &input["catalog"]).is_err());
}

#[tokio::test]
async fn protocol_failure_does_not_replay_or_expose_stderr() {
    let (dir, ws, mut input) = setup();
    let bridge = host(ws, &mut input);
    let output = bridge
        .tool("call_dynamic_tool", "test", dynamic("bad"), "default")
        .await
        .unwrap();
    assert_eq!(output["isError"], true);
    assert!(!output.to_string().contains("private"));
    assert_eq!(
        fs::read_to_string(dir.path().join("calls")).unwrap(),
        "bad\n"
    );
}

#[tokio::test]
async fn abort_kills_plugin_while_call_is_pending() {
    let (dir, ws, mut input) = setup();
    let bridge = host(ws, &mut input);
    let task = tokio::spawn(async move {
        bridge
            .tool("call_dynamic_tool", "wait", dynamic("sleep"), "default")
            .await
    });
    let wait = || tokio::time::sleep(Duration::from_millis(10));
    timeout(Duration::from_secs(5), async {
        while !dir.path().join("calls").is_file() {
            wait().await
        }
    })
    .await
    .unwrap();
    let pid = fs::read_to_string(dir.path().join("started"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    timeout(Duration::from_secs(5), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            wait().await
        }
    })
    .await
    .unwrap();
}

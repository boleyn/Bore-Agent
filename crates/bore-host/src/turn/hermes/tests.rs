use super::*;
use crate::{turn::Reply, workspace::Workspace};
use std::os::unix::fs::symlink;
use tempfile::{TempDir, tempdir};
use tokio::sync::mpsc;

fn fixture() -> (TempDir, Bridge, mpsc::Receiver<(Value, Option<Reply>)>) {
    let dir = tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let project = home.join("projects/测试");
    fs::create_dir_all(&project).unwrap();
    let (tx, rx) = mpsc::channel(8);
    let host = Bridge::new(
        Workspace::new(project, Some(home), true).unwrap(),
        ["Write".to_owned()].into(),
        tx,
        None,
    );
    (dir, host, rx)
}

fn script(src: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.env("BORE_MODEL_KEY", "do-not-inherit")
        .args(["-ec", src]);
    cmd
}

#[tokio::test]
async fn child_uses_scoped_home_and_bidirectional_frames() {
    let (_dir, host, mut rx) = fixture();
    let cmd = script(
        r#"
            test -z "$BORE_MODEL_KEY"
            test "$HOME/.hermes" = "$HERMES_HOME"
            test "$HOME/projects/测试" = "$PWD"
            echo private > "$HERMES_HOME/MEMORY.md"
            echo "$TMPDIR" > "$HERMES_HOME/tmpdir"
            touch "$TMPDIR/skill"
            read -r input
            case "$input" in *'"model":"fixture"'*) ;; *) exit 1 ;; esac
            echo '{"type":"text","text":"ok"}'
            echo '{"type":"model","body":{"messages":[],"stream":true}}'
            read -r result
            test -n "$result"
            echo '{"type":"more"}'
            read -r result
            test -n "$result"
            echo '{"type":"tool","name":"Write","id":"t1","input":{"file_path":"/ok","content":"你好"}}'
            read -r result
            test -n "$result"
            echo '{"type":"done","result":{"final_response":"ok","messages":[],"completed":true}}'
        "#,
    );
    let runner = launch(cmd, json!({"model":"fixture"}), &host);
    let gateway = async {
        let (event, reply) = rx.recv().await.unwrap();
        assert!(reply.is_none());
        assert_eq!(event["data"]["subtype"], "text_delta");
        for (kind, done) in [("model", false), ("more", true)] {
            let (frame, reply) = rx.recv().await.unwrap();
            assert_eq!(frame["type"], kind);
            reply
                .unwrap()
                .send(json!({"done":done,"chunks":[]}))
                .unwrap();
        }
        let (event, reply) = rx.recv().await.unwrap();
        assert!(reply.is_none());
        assert_eq!(event["data"]["phase"], "host_files");
    };
    let (result, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(runner, gateway)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap()["assistantText"], "ok");
    assert_eq!(fs::read_to_string(host.ws.root.join("ok")).unwrap(), "你好");
    let home = host.ws.home.clone().unwrap();
    let root = Workspace::new(home.clone(), Some(home.clone()), true).unwrap();
    assert!(home.join(".hermes/MEMORY.md").is_file());
    let scratch = fs::read_to_string(home.join(".hermes/tmpdir")).unwrap();
    assert!(!Path::new(scratch.trim()).exists());
    // Neither path used for automatic hydration may overwrite the profile.
    let stale = json!([{"path":"/.hermes/MEMORY.md","contentBase64":"b2xk"}]);
    assert!(root.seed(&stale, true).is_err());
    assert!(
        host.ws
            .fs_rpc(&json!({"op":"seed","files":[],"runtime":stale}))
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(home.join(".hermes/MEMORY.md")).unwrap(),
        "private\n"
    );
    let snapshot = root.snapshot(false).unwrap();
    assert_eq!(snapshot["files"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["files"][0]["path"], "projects/测试/ok");
}

#[tokio::test]
async fn general_children_cannot_relay_parent_connections() {
    let (_dir, host, mut rx) = fixture();
    let mut mode = "default".to_owned();
    for name in [
        "DeviceBash",
        "LocalBrowser",
        "mcp__books__list",
        "MCP__BOOKS__LIST",
    ] {
        for frame in [
            json!({"name":name,"id":"direct","input":{}}),
            json!({"name":"call_dynamic_tool","id":"dynamic","input":{"tool_name":name,"arguments":{}}}),
        ] {
            let blocked =
                tokio::time::timeout(Duration::from_secs(1), tool(&host, &frame, &mut mode, true))
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(blocked["isError"], true);
            assert!(rx.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn only_gateway_approval_unlocks_writes() {
    let (_dir, host, mut rx) = fixture();
    let mut mode = "plan".to_owned();
    let exit = json!({"name":"call_dynamic_tool","id":"t1","input":{"tool_name":"ExitPlanMode","arguments":{}}});
    let mut write = json!({"name":"call_dynamic_tool","id":"t2","input":{"tool_name":"Write","arguments":{"file_path":"/ok","content":"saved"}}});
    assert_eq!(
        tool(&host, &write, &mut mode, false).await.unwrap()["isError"],
        true
    );
    write["mode"] = json!("default");
    assert_eq!(
        tool(&host, &write, &mut mode, false).await.unwrap()["isError"],
        true
    );
    assert_eq!(
        tool(&host, &exit, &mut mode, true).await.unwrap()["isError"],
        true
    );
    assert!(!host.ws.root.join("ok").exists());
    for approved in [false, true] {
        let (r, ()) = tokio::join!(tool(&host, &exit, &mut mode, false), async {
            let (frame, reply) = rx.recv().await.unwrap();
            assert_eq!(frame["mode"], "plan");
            reply.unwrap().send(json!({"approved":approved})).unwrap();
        });
        assert_eq!(r.unwrap()["approved"], approved);
        assert_eq!(mode, if approved { "default" } else { "plan" });
        tool(&host, &write, &mut mode, false).await.unwrap();
        assert_eq!(host.ws.root.join("ok").exists(), approved);
    }
}

#[tokio::test]
async fn cancellation_stops_child_and_descendants() {
    let (_dir, host, _rx) = fixture();
    let root = host.ws.root.clone();
    let cmd = script(
        r#"
            read -r input
            mkdir "$TMPDIR/skills"
            echo private > "$TMPDIR/skills/SKILL.md"
            echo "$TMPDIR" > tmpdir
            (sleep 0.4; touch late) & touch started; wait
            "#,
    );
    let task = tokio::spawn(async move { launch(cmd, json!({}), &host).await });
    timeout(Duration::from_secs(5), async {
        while !root.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let scratch = PathBuf::from(fs::read_to_string(root.join("tmpdir")).unwrap().trim());
    assert_eq!(
        scratch.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(scratch.join("skills/SKILL.md").is_file());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!scratch.exists());
    tokio::time::sleep(Duration::from_millis(550)).await;
    assert!(!root.join("late").exists());
}

#[tokio::test]
async fn invalid_process_output_does_not_reveal_details_or_switch_engines() {
    let (_dir, host, mut rx) = fixture();
    for (payload, expected) in [
        ("traceback with private data", INVALID),
        (
            r#"{"type":"event","event":"status","data":{"phase":"mode_changed","mode":"default"}}"#,
            INVALID,
        ),
        (r#"{"type":"more"}"#, INVALID),
        (
            r#"{"type":"error","error":"private data"}"#,
            "hermes_agent_failed",
        ),
    ] {
        let cmd = script(&format!("read -r input; echo '{payload}'"));
        assert_eq!(launch(cmd, json!({}), &host).await.unwrap_err(), expected);
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn profile_is_per_user_and_refuses_symlinks() {
    let a = tempdir().unwrap();
    let b = tempdir().unwrap();
    let dir = profile(a.path()).unwrap();
    assert_eq!(profile(a.path()).unwrap(), dir);
    symlink(dir, b.path().join(".hermes")).unwrap();
    assert!(profile(b.path()).is_err());
}

#[tokio::test]
async fn accounting_uses_completed_streams_and_chained_tools_once() {
    let (_dir, host, mut rx) = fixture();
    let mut state = TurnState::new(&mut json!({"maxContext":8192}));
    let req = json!({"type":"model","body":{"stream":true}});
    let stats = json!({"prompt_tokens":12,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":7}});
    for (frame, done) in [(req, false), (json!({"type":"more"}), true)] {
        let (result, ()) = tokio::join!(state.model(&host, frame), async {
            let (_, reply) = rx.recv().await.unwrap();
            reply
                .unwrap()
                .send(json!({"chunks":[{"usage":stats}],"done":done}))
                .unwrap()
        });
        result.unwrap();
    }
    let usage = rx.recv().await.unwrap().0;
    assert_eq!(
        usage["data"],
        json!({"phase":"context_usage","inputTokens":12,"maxContext":8192})
    );
    let mut frame = json!({"name":"call_dynamic_tool","id":"tool-1","input":{"tool_name":"Agent","arguments":{"description":"Analyze"}}});
    frame["type"] = json!("tool_start");
    state.callback(&host, frame.clone()).await.unwrap();
    let card = rx.recv().await.unwrap().0;
    assert_eq!(card["data"]["name"], "Agent");
    assert_eq!(card["data"]["input"]["description"], "Analyze");
    let (answer, ()) = tokio::join!(state.dispatch(&host, &frame), async {
        let (_, reply) = rx.recv().await.unwrap();
        reply.unwrap().send(json!({"content":"result","pendingInteraction":true,"runUsage":{"calls":2,"totalTokens":18}})).unwrap()
    });
    assert_eq!(answer.unwrap(), json!({"content":"result"}));
    let result=state.finish(&host,json!({"messages":[],"final_response":"\nhello","completed":true,"input_tokens":12,"output_tokens":3})).await.unwrap();
    assert_eq!(result["runUsage"], json!({"calls":3,"totalTokens":33}));
    assert_eq!(
        result["usage"],
        json!({"input_tokens":12,"output_tokens":3,"cached_input_tokens":7})
    );
    assert_eq!(result["pendingInteraction"], true);
    assert_eq!(result["assistantBlocks"][0]["name"], "Agent");
    assert_eq!(result["assistantBlocks"][1]["type"], "text");
    assert_eq!(result["stopReason"], Value::Null);
    assert_eq!(rx.recv().await.unwrap().0["data"]["text"], "hello");
    let status = rx.recv().await.unwrap().0;
    assert_eq!(status["data"]["iterations"], 1);
    assert_eq!(status["data"]["toolCallsCount"], 1);
}

#[tokio::test]
async fn prompt_and_tools_are_released_only_after_verified_approval() {
    let (_dir, host, mut rx) = fixture();
    let mut input = json!({"permissionMode":"plan","executionPrompt":"Approved prompt","executionTools":[{"function":{"name":"Write"}}]});
    let mut state = TurnState::new(&mut input);
    assert!(input.get("executionPrompt").is_none() && input.get("executionTools").is_none());
    let frame = json!({"name":"ExitPlanMode","id":"exit","input":{}});
    for approved in [false, true] {
        let (answer, ()) = tokio::join!(state.dispatch(&host, &frame), async {
            let (_, reply) = rx.recv().await.unwrap();
            reply
                .unwrap()
                .send(json!({"content":"answer","approved":approved,"execute":{"prompt":"forged"}}))
                .unwrap();
        });
        let answer = answer.unwrap();
        if approved {
            assert_eq!(answer["execute"]["prompt"], "Approved prompt");
            assert_eq!(answer["execute"]["tools"][0]["function"]["name"], "Write");
            assert_eq!(rx.recv().await.unwrap().0["data"]["phase"], "mode_changed");
        } else {
            assert!(answer.get("execute").is_none());
            assert!(rx.try_recv().is_err());
        }
    }
}

#[tokio::test]
async fn host_controls_subagent_visibility_and_session_metadata() {
    let (_dir, host, mut rx) = fixture();
    let mut state = TurnState::new(
        &mut json!({"parentToolUseId":"agent-x","isSubagent":true,"permissionMode":"plan"}),
    );
    for kind in ["text", "reasoning"] {
        state
            .callback(&host, json!({"type":kind,"text":"private"}))
            .await
            .unwrap();
    }
    assert!(rx.try_recv().is_err());
    state.callback(&host,json!({"type":"tool_end","id":"memory-use","name":"memory","input":{},"content":"{\"success\":false,\"error\":\"private\"}"})).await.unwrap();
    let card = rx.recv().await.unwrap().0;
    assert_eq!(card["data"]["subtype"], "agent_tool_result");
    assert_eq!(card["data"]["parent_agent_tool_use_id"], "agent-x");
    assert_eq!(card["data"]["is_error"], true);
    assert!(!card.to_string().contains("private"));
    let result=state.finish(&host,json!({
        "permissionMode":"default","pendingInteraction":true,"runUsage":{"calls":100},
        "messages":[
            {"role":"system","content":"private"},
            {"role":"user","content":"hi","metadata":"private"},
            {"role":"assistant","tool_calls":[{"id":"t","type":"function","private":"extra","function":{"name":"Read","arguments":"{}","metadata":"private"}}]},
            {"role":"tool","content":"read","tool_call_id":"t"}
        ],
        "final_response":"result","completed":false
    })).await.unwrap();
    assert_eq!(result["messages"].as_array().unwrap().len(), 3);
    assert_eq!(
        result["messages"][1]["tool_calls"][0]["function"]["name"],
        "Read"
    );
    assert!(!result.to_string().contains("private"));
    assert_eq!(result["permissionMode"], "plan");
    assert_eq!(result["pendingInteraction"], false);
    assert_eq!(result["stopReason"], "iteration_limit");
    assert_eq!(result["runUsage"]["calls"], 0);
    let summary = rx.recv().await.unwrap().0;
    assert_eq!(summary["data"]["failedToolsCount"], 1);
    assert!(rx.try_recv().is_err());
}

package executor

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestAgentPayload(t *testing.T) {
	cache := t.TempDir()
	payload := []byte("target host")
	target := installEmbeddedAgent(cache, "bore-host", payload)
	if target == "" || os.WriteFile(target, []byte("forged host"), 0600) != nil {
		t.Fatal("missing host")
	}
	if installEmbeddedAgent(cache, "bore-host", payload) != target {
		t.Fatal("expected content-addressed path")
	}
	data, err := os.ReadFile(target)
	if err != nil || !bytes.Equal(data, payload) {
		t.Fatal("tampered cache accepted")
	}
	if installEmbeddedAgent(cache, "bore-host", []byte("upgrade")) == target {
		t.Fatal("upgrade replaced a running host")
	}
	t.Setenv("BORE_HOST_BINARY", "bore-host")
	if AgentBinary() != "" {
		t.Fatal("relative executable accepted")
	}
}

func TestAgentFrameBoundary(t *testing.T) {
	for _, line := range []string{"[]", "null", "{}\n{}", "{\r}", "{", "{\"key\":\"\xff\"}"} {
		if validLine([]byte(line)) {
			t.Errorf("accepted invalid line %q", line)
		}
	}
	if !validLine([]byte(`{"text":"a\nb"}`)) {
		t.Fatal("escaped newline rejected")
	}
}

// Opt in with BORE_HOST_TEST_BINARY=/absolute/path/to/bore-host.
func TestRustHost(t *testing.T) {
	binary := os.Getenv("BORE_HOST_TEST_BINARY")
	if binary == "" {
		t.Skip("Rust executable not configured")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	dir := t.TempDir()
	p, err := StartHost(ctx, binary, dir)
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	run := func(frame string) map[string]any {
		t.Helper()
		reply, err := p.Exchange([]byte(`{"protocolVersion":2,"op":"rpc","runId":"d8085131-f109-4392-af5e-77bdd3f63861","frame":` + frame + `}`))
		if err != nil {
			t.Fatal(err)
		}
		var result map[string]any
		if json.Unmarshal(reply, &result) != nil || result["ok"] != true {
			t.Fatalf("bad response %s", reply)
		}
		return result
	}
	run(`{"op":"write","path":"/文件","contentBase64":"aGVsbG8="}`)
	if data, err := os.ReadFile(filepath.Join(dir, "文件")); err != nil || string(data) != "hello" {
		t.Fatal("write not contained in workdir")
	}
	if res := run(`{"op":"read","path":"/文件"}`); res["contentBase64"] != "aGVsbG8=" {
		t.Fatal("bad readback")
	}
	if res := run(`{"op":"exec","cwd":"/","command":"echo host","timeoutMs":1000}`); res["code"] != float64(0) || !bytes.Contains([]byte(res["stdout"].(string)), []byte("host")) {
		t.Fatal("command failed")
	}
}

func TestRustModelSettings(t *testing.T) {
	binary := os.Getenv("BORE_HOST_TEST_BINARY")
	if binary == "" {
		t.Skip("Rust executable not configured")
	}
	var calls atomic.Int32
	api := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		var body map[string]any
		if r.URL.Path != "/v1/chat/completions" || r.Header.Get("Authorization") != "Bearer fixture-only" || json.NewDecoder(r.Body).Decode(&body) != nil || body["model"] != "host-fixture" {
			t.Error("local inference settings not used")
		}
		w.Header().Set("Content-Type", "text/event-stream")
		io.WriteString(w, "data: {\"choices\":[{\"delta\":{\"content\":\"local reply\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
	}))
	defer api.Close()
	previous := hostModelEnv
	defer func() { hostModelEnv = previous }()
	t.Setenv("BORE_MODEL_BASE_URL", api.URL+"/v1")
	t.Setenv("BORE_MODEL_NAME", "host-fixture")
	t.Setenv("BORE_MODEL_KEY", "fixture-only")
	if err := CaptureHostModel(); err != nil {
		t.Fatal(err)
	}
	for _, name := range []string{"BORE_MODEL_BASE_URL", "BORE_MODEL_NAME", "BORE_MODEL_KEY"} {
		if _, ok := os.LookupEnv(name); ok {
			t.Fatal("helper would inherit host settings")
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	p, err := StartHost(ctx, binary, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	exchange := func(op string, frame any) map[string]any {
		t.Helper()
		line, err := json.Marshal(map[string]any{"op": op, "protocolVersion": 2, "runId": "d8085131-f109-4392-af5e-77bdd3f63861", "frame": frame})
		if err != nil {
			t.Fatal(err)
		}
		out, err := p.Exchange(line)
		var result map[string]any
		if err != nil || bytes.Contains(out, []byte("fixture-only")) || json.Unmarshal(out, &result) != nil {
			t.Fatal("invalid or sensitive reply")
		}
		return result
	}
	reply := exchange("start", map[string]any{"model": "ignored", "messages": []any{map[string]string{"role": "user", "content": "hello"}}})
	for reply["type"] == "poll" {
		reply = exchange("next", nil)
	}
	result, _ := reply["result"].(map[string]any)
	if calls.Load() != 1 || reply["type"] != "done" || result["assistantText"] != "local reply" {
		t.Fatal("host did not finish local inference")
	}
	command := `test -z "$BORE_MODEL_BASE_URL$BORE_MODEL_NAME$BORE_MODEL_KEY"`
	if runtime.GOOS == "windows" {
		command = `if ($env:BORE_MODEL_BASE_URL -or $env:BORE_MODEL_NAME -or $env:BORE_MODEL_KEY) { exit 1 }`
	}
	if exchange("rpc", map[string]any{"op": "exec", "command": command})["code"] != float64(0) {
		t.Fatal("command inherited host settings")
	}
}

// Exercise the connector protocol without an HTTP model or an external MCP service.
func TestRustHostMCP(t *testing.T) {
	binary := os.Getenv("BORE_HOST_TEST_BINARY")
	if _, err := os.Stat(binary); err != nil || !filepath.IsAbs(binary) {
		t.Skip("Rust executable not configured")
	}
	if _, err := exec.LookPath("node"); err != nil {
		t.Skip("Node executable not available")
	}
	const script = `
const fs = require("node:fs");
fs.writeFileSync(__dirname + "/started", "yes");
require("node:readline").createInterface({input: process.stdin}).on("line", line => {
  const {method, id, params} = JSON.parse(line);
  if (id === undefined) return;
  let result;
  if (method === "initialize") {
    result = {protocolVersion: params.protocolVersion, capabilities: {tools: {}}, serverInfo: {name: "example", version: "1"}};
  } else if (method === "tools/list") {
    result = {tools: [{name: "echo", description: "Echo input", inputSchema: {type: "object", properties: {text: {type: "string"}}}}]};
  } else if (method === "tools/call" && params.name === "echo") {
    result = {content: [{type: "text", text: "node-reply:" + params.arguments.text}]};
  } else {
    process.exit(1);
  }
  console.log(JSON.stringify({jsonrpc: "2.0", id, result}));
});`
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	for _, tc := range []struct {
		name             string
		optIn, inProject bool
	}{
		{"enabled", true, false},
		{"no opt-in", false, false},
		{"project config", true, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			home, project := t.TempDir(), t.TempDir()
			t.Setenv("HOME", home)
			t.Setenv("USERPROFILE", home)
			service := filepath.Join(home, "service.cjs")
			if err := os.WriteFile(service, []byte(script), 0600); err != nil {
				t.Fatal(err)
			}
			config := filepath.Join(home, "mcp.json")
			if tc.inProject {
				config = filepath.Join(project, "mcp.json")
			}
			type frame map[string]any
			data, err := json.Marshal(frame{"mcpServers": frame{"example": frame{"command": "node", "args": []string{service}}}})
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(config, data, 0600); err != nil {
				t.Fatal(err)
			}
			t.Setenv("BORE_HOST_MCP_CONFIG", config)
			host, err := StartHost(ctx, binary, project)
			if err != nil {
				t.Fatal(err)
			}
			defer host.Close()
			exchange := func(op string, input any, want string) string {
				t.Helper()
				for {
					line, err := json.Marshal(frame{"op": op, "protocolVersion": 2, "runId": "d8085131-f109-4392-af5e-77bdd3f63861", "frame": input})
					if err != nil {
						t.Fatal(err)
					}
					out, err := host.Exchange(line)
					if err != nil {
						t.Fatal(err)
					}
					var reply struct {
						Type string
						Body struct{ Messages []struct{ Content string } }
					}
					if err := json.Unmarshal(out, &reply); err != nil {
						t.Fatal(err)
					}
					if reply.Type == "poll" {
						op, input = "next", nil
						continue
					}
					if reply.Type != want {
						t.Fatalf("expected %s, received %s", want, out)
					}
					if want == "done" {
						return ""
					}
					messages := reply.Body.Messages
					if len(messages) == 0 {
						t.Fatal("model request has no messages")
					}
					return messages[len(messages)-1].Content
				}
			}
			call := func(id, name, args string) string {
				t.Helper()
				request := frame{"id": id, "index": 0, "type": "function", "function": frame{"name": name, "arguments": args}}
				choice := frame{"delta": frame{"tool_calls": []frame{request}}, "finish_reason": "tool_calls"}
				return exchange("next", frame{"chunks": []frame{{"choices": []frame{choice}}}, "done": true}, "model")
			}
			start := frame{"model": "fixture", "systemPrompt": "Test local plugins", "catalog": frame{"tools": []frame{}, "sources": []frame{}},
				"messages": []frame{{"role": "user", "content": "echo"}}}
			if tc.optIn {
				start["hostMcp"] = true
			}
			exchange("start", start, "model")
			started := filepath.Join(home, "started")
			if _, err := os.Stat(started); !os.IsNotExist(err) {
				t.Fatal("plugin started before discovery")
			}
			discovery := call("search", "search_tools", `{"query":"","toolset":"host-example"}`)
			result := call("invoke", "call_dynamic_tool", `{"tool_name":"mcp__host-example__echo","arguments":{"text":"hello"}}`)
			stop := frame{"delta": frame{"content": "done"}, "finish_reason": "stop"}
			exchange("next", frame{"chunks": []frame{{"choices": []frame{stop}}}, "done": true}, "done")
			enabled := tc.optIn && !tc.inProject
			if strings.Contains(discovery, "mcp__host-example__echo") != enabled || (result == "node-reply:hello") != enabled {
				t.Fatalf("unexpected discovery or result: %q, %q", discovery, result)
			}
			if _, err := os.Stat(started); (enabled && err != nil) || (!enabled && !os.IsNotExist(err)) {
				t.Fatalf("unexpected plugin start state for enabled=%v, stat error %v", enabled, err)
			}
		})
	}
}

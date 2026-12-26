package executor

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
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

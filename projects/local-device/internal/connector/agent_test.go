package connector

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"fastgpt.local/local-device/internal/grant"
	"fastgpt.local/local-device/internal/journal"
	"fastgpt.local/local-device/internal/operation"
	"fastgpt.local/local-device/internal/protocol"
	"github.com/coder/websocket"
)

// Run the test executable itself as a cross-platform, deterministic stdio host.
func TestMain(m *testing.M) {
	if len(os.Args) == 2 && os.Args[1] == "stdio" {
		if os.Getenv("BORE_DEVICE_PRIVATE") != "" {
			os.Exit(2)
		}
		input := bufio.NewReader(os.Stdin)
		for {
			line, err := input.ReadBytes('\n')
			if err != nil {
				os.Exit(0)
			}
			if string(line) == "{\"wait\":true}\n" {
				if os.WriteFile("waiting", []byte("ready"), 0600) != nil {
					os.Exit(3)
				}
				time.Sleep(time.Minute)
			}
			os.Stdout.Write(line)
		}
	}
	os.Exit(m.Run())
}

func TestDesktopAgent(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	t.Setenv("BORE_HOST_BINARY", self)
	t.Setenv("BORE_DEVICE_PRIVATE", "should never reach host")
	ledger, err := journal.Open(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	defer ledger.Close()
	owner := grant.Owner{DeviceID: "device", TeamID: "team", MemberID: "member"}
	open, err := NewLocalSessionFactory(LocalOptions{AccountMode: true, DeviceID: owner.DeviceID, Journal: ledger})
	if err != nil {
		t.Fatal(err)
	}
	local, err := open(ctx, owner)
	if err != nil {
		t.Fatal(err)
	}
	approved := grant.Grant{Owner: owner, ID: "grant", Version: 1, AppID: "app", ChatID: "chat", SourceTarget: "entry", Workdir: t.TempDir()}
	if err := local.Grants.Approve(ctx, approved); err != nil {
		t.Fatal(err)
	}
	sockets := make(chan *websocket.Conn, 1)
	server := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-Bore-Agent") != "stdio-v1" {
			t.Error("missing capability")
		}
		socket, err := websocket.Accept(w, r, nil)
		if err == nil {
			sockets <- socket
		}
	}))
	defer server.Close()
	done := make(chan error, 1)
	go func() {
		done <- Connect(ctx, Options{URL: "wss" + strings.TrimPrefix(server.URL, "https"), Ticket: strings.Repeat("a", 43), OpenSession: open, HTTPClient: server.Client()})
	}()
	defer func() { cancel(); <-done }()
	var ws *websocket.Conn
	select {
	case ws = <-sockets:
	case <-ctx.Done():
		t.Fatal("connection failed")
	}
	defer ws.CloseNow()
	ws.SetReadLimit(protocol.MaxFrameBytes)
	send := func(frame protocol.Frame) {
		t.Helper()
		frame.Version, frame.Epoch, frame.ServerTime = protocol.Version, "epoch", time.Now().UnixMilli()
		data, err := json.Marshal(frame)
		if err != nil {
			t.Fatal(err)
		}
		if err := ws.Write(ctx, websocket.MessageText, data); err != nil {
			t.Fatal(err)
		}
	}
	read := func() protocol.Frame {
		t.Helper()
		_, data, err := ws.Read(ctx)
		if err != nil {
			t.Fatal(err)
		}
		frame, err := protocol.Decode(data)
		if err != nil {
			t.Fatal(err)
		}
		return frame
	}
	id := operation.Query{ID: "agent", GrantID: approved.ID, GrantVersion: 1}
	index := 0
	agent := func(op string, seq uint32, data []byte, final *bool) {
		t.Helper()
		index++
		send(protocol.Frame{Type: "agent", RequestID: fmt.Sprintf("r%d", index), OperationID: id.ID,
			AgentRequest: &protocol.AgentRequest{Query: id, Op: op, Seq: seq, Data: data, Final: final}})
	}
	expect := func(wantError string) *protocol.AgentResult {
		t.Helper()
		response := read()
		if response.Error != wantError || response.OperationID != id.ID || (wantError == "" && response.AgentResult == nil) {
			t.Fatalf("response %s/%s, expected %q", response.Type, response.Error, wantError)
		}
		return response.AgentResult
	}
	send(protocol.Frame{Type: "welcome", Owner: &owner})
	agent("open", 0, nil, nil)
	expect("grant_revoked")
	send(protocol.Frame{Type: "grant_renew", Grant: &approved, GrantID: approved.ID, RequestID: "renew", LeaseExpiresAt: time.Now().Add(30 * time.Second).UnixMilli()})
	if f := read(); f.Type != "grant_result" {
		t.Fatalf("renewal failed: %s", f.Error)
	}
	local.Service.SetPaused(true)
	agent("open", 0, nil, nil)
	expect("device_paused")
	local.Service.SetPaused(false)
	agent("open", 0, nil, nil)
	expect("")
	agent("open", 0, nil, nil)
	expect("device_busy")
	id.GrantVersion++
	agent("close", 0, nil, nil)
	expect("agent_session_closed")
	id.GrantVersion--
	yes, no := true, false
	line := []byte(`{"message":"` + strings.Repeat("你好", 20000) + `"}`)
	agent("write", 1, line[:protocol.AgentChunkBytes], &no)
	expect("")
	agent("write", 1, []byte("{}"), &yes)
	expect("agent_frame_invalid")
	agent("write", 2, line[protocol.AgentChunkBytes:], &yes)
	part := expect("")
	if !part.More || len(part.Data) != protocol.AgentChunkBytes {
		t.Fatal("response was not chunked")
	}
	agent("pull", 3, nil, nil)
	rest := expect("")
	if rest.More || !bytes.Equal(append(part.Data, rest.Data...), line) {
		t.Fatal("bad response")
	}
	agent("write", 4, []byte("{}"), &yes)
	if string(expect("").Data) != "{}" {
		t.Fatal("host was not reusable")
	}
	seq := uint32(5)
	for _, mode := range []string{"close", "stop", "revoke"} {
		marker := filepath.Join(approved.Workdir, "waiting")
		agent("write", seq, []byte(`{"wait":true}`), &yes)
		for {
			if _, err := os.Stat(marker); err == nil {
				break
			}
			if ctx.Err() != nil {
				t.Fatal("host did not use approved workdir")
			}
			time.Sleep(10 * time.Millisecond)
		}
		if err := os.Remove(marker); err != nil {
			t.Fatal(err)
		}
		switch mode {
		case "close":
			agent("close", 9, nil, nil)
			one, two := read(), read()
			if (one.Type == "agent_result") == (two.Type == "agent_result") {
				t.Fatal("close must interrupt blocked command")
			}
		case "stop":
			if !local.Service.StopActive() {
				t.Fatal("tray stop missed active host")
			}
			if read().Type != "agent_error" {
				t.Fatal("unexpected successful result after stop")
			}
		case "revoke":
			if err := local.Grants.Revoke(ctx, approved.ID); err != nil {
				t.Fatal(err)
			}
			if read().Type != "agent_error" {
				t.Fatal("unexpected successful result after revoke")
			}
		}
		for local.Service.HasActive() {
			if ctx.Err() != nil {
				t.Fatal("active slot leaked")
			}
			time.Sleep(10 * time.Millisecond)
		}
		id.ID += "N"
		agent("open", 0, nil, nil)
		if mode == "revoke" {
			expect("grant_revoked")
			break
		}
		expect("")
		seq = 1
	}
}

// TestDesktopBridge is the desktop peer for the Rust desktop_bridge test. It binds its
// approval to the test directory and accepts only the loopback fixture.
func TestDesktopBridge(t *testing.T) {
	address := os.Getenv("BORE_TEST_WEB_GATEWAY")
	root := os.Getenv("BORE_TEST_ROOT")
	if address == "" {
		t.Skip("started by the Rust desktop_bridge test")
	}
	if !strings.HasPrefix(address, "ws://127.0.0.1:") || !strings.HasPrefix(filepath.Base(root), "bore-bridge-") || !filepath.IsAbs(root) {
		t.Fatal("unexpected fixture")
	}
	ledger, err := journal.Open(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	defer ledger.Close()
	open, err := NewLocalSessionFactory(LocalOptions{
		DeviceID: "desktop", Journal: ledger,
		Confirm: func(context.Context, grant.Grant) (string, error) { return root, nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	connected := false
	err = Connect(ctx, Options{URL: address, Ticket: os.Getenv("BORE_TEST_BRIDGE_TOKEN"), OpenSession: open, OnConnected: func() { connected = true }})
	if !connected || ctx.Err() != nil {
		t.Fatalf("bridge failed: %v", err)
	}
}

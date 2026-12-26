package connector

import (
	"bytes"
	"context"
	"crypto/ed25519"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"testing"
	"time"

	"fastgpt.local/local-device/internal/grant"
	"fastgpt.local/local-device/internal/journal"
)

// TestRustGateway is opt-in and exercises a disposable local server, account,
// project and database. It never connects to a non-loopback public deployment.
func TestRustGateway(t *testing.T) {
	origin := os.Getenv("BORE_DEVICE_TEST_ORIGIN")
	if origin == "" {
		t.Skip("requires disposable bore-server fixture")
	}
	rpc := os.Getenv("BORE_DEVICE_TEST_DISPATCH")
	for _, target := range []string{origin, rpc} {
		u, err := url.Parse(target)
		if err != nil || u.Hostname() != "127.0.0.1" || u.Scheme != "http" || u.User != nil {
			t.Fatal("expected local test server")
		}
	}
	user, project := os.Getenv("BORE_DEVICE_TEST_USER"), os.Getenv("BORE_DEVICE_TEST_PROJECT")
	if user == "" || project == "" || os.Getenv("BORE_HOST_TEST_BINARY") == "" {
		t.Fatal("missing fixture settings")
	}
	t.Setenv("BORE_HOST_BINARY", os.Getenv("BORE_HOST_TEST_BINARY"))
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	client := &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	type object = map[string]any
	post := func(path string, v object) object {
		t.Helper()
		target := origin + "/api/core/localDevice/" + path
		if path == "dispatch" {
			target = rpc
		}
		raw, err := json.Marshal(v)
		if err != nil {
			t.Fatal(err)
		}
		r, err := http.NewRequestWithContext(ctx, "POST", target, bytes.NewReader(raw))
		if err != nil {
			t.Fatal(err)
		}
		r.Header.Set("Content-Type", "application/json")
		if path == "dispatch" {
			r.Header.Set("X-Bore-Internal", os.Getenv("BORE_DEVICE_TEST_INTERNAL"))
		} else {
			r.Header.Set("Authorization", "Bearer "+os.Getenv("BORE_DEVICE_TEST_SESSION"))
		}
		result, err := client.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer result.Body.Close()
		var reply object
		if json.NewDecoder(result.Body).Decode(&reply) != nil || result.StatusCode != 200 {
			t.Fatalf("%s: %d (%v)", path, result.StatusCode, reply["error"])
		}
		return reply
	}
	p, err := NewPlatformClient(origin, client)
	if err != nil {
		t.Fatal(err)
	}
	gateway, err := p.Discover(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if gateway != "ws://"+origin[len("http://"):]+"/local-device/connect" {
		t.Fatal("unexpected discovery URL")
	}
	_, key, err := ed25519.GenerateKey(nil)
	if err != nil {
		t.Fatal(err)
	}
	pairing, err := p.StartPairing(ctx, "Test laptop", "linux", key)
	if err != nil {
		t.Fatal(err)
	}
	if poll, err := p.PollPairing(ctx, pairing); err != nil || poll.Status != "pending" {
		t.Fatal("expected pending pairing")
	}
	confirmed := post("pair", object{"action": "confirm", "pairingId": pairing.PairingID, "confirmationCode": pairing.ConfirmationCode})
	paired, err := p.PollPairing(ctx, pairing)
	if err != nil || paired.DeviceID != confirmed["deviceId"] || paired.Status != "confirmed" {
		t.Fatal("pairing failed")
	}
	device := paired.DeviceID
	ticket, err := p.Authenticate(ctx, device, key)
	if err != nil {
		t.Fatal(err)
	}
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "工作区"), 0700); err != nil {
		t.Fatal(err)
	}
	ledger, err := journal.Open(filepath.Join(t.TempDir(), "state"))
	if err != nil {
		t.Fatal(err)
	}
	defer ledger.Close()
	open, err := NewLocalSessionFactory(LocalOptions{DeviceID: device, Journal: ledger, Confirm: func(context.Context, grant.Grant) (string, error) { return root, nil }})
	if err != nil {
		t.Fatal(err)
	}
	online := make(chan struct{})
	done := make(chan error, 1)
	go func() {
		done <- Connect(ctx, Options{URL: gateway, Ticket: ticket.Ticket, OpenSession: open, OnConnected: func() { close(online) }})
	}()
	select {
	case <-online:
	case err := <-done:
		t.Fatalf("connection failed: %v", err)
	case <-ctx.Done():
		t.Fatal("connection timeout")
	}
	defer func() { cancel(); <-done }()
	post("manage", object{"action": "rename", "deviceId": device, "name": "Updated"})
	post("manage", object{"action": "remark", "deviceId": device, "remark": "Test"})
	listed := post("manage", object{"action": "list"})["devices"].([]any)
	if len(listed) == 0 || listed[0].(object)["online"] != true {
		t.Fatal("not online")
	}
	folders := post("directories", object{"deviceId": device})
	if folders["current"] != root || len(folders["children"].([]any)) != 1 {
		t.Fatal("invalid folder listing")
	}
	grant := post("grant", object{"action": "request", "appId": project, "deviceId": device})["grant"].(object)
	if grant["workdir"] != root {
		t.Fatal("wrong approved directory")
	}
	active := post("grant", object{"action": "request", "appId": project, "deviceId": device})["grant"].(object)
	if active["grantId"] != grant["grantId"] {
		t.Fatal("grant was not reused")
	}
	dispatch := func(operation string, n int, data string) object {
		t.Helper()
		req := object{"op": operation, "operationId": "host", "grantId": active["grantId"], "grantVersion": active["version"], "seq": n}
		if operation == "write" {
			req["data"] = base64.StdEncoding.EncodeToString([]byte(data))
			req["final"] = true
		}
		return post("dispatch", object{"action": "agent", "principal": object{"teamId": user, "memberId": user}, "deviceId": device, "agentRequest": req})["data"].(object)
	}
	dispatch("open", 0, "")
	response := dispatch("write", 1, `{"protocolVersion":2,"runId":"d8085131-f109-4392-af5e-77bdd3f63861","op":"rpc","frame":{"op":"stat","path":"/工作区"}}`)
	line, err := base64.StdEncoding.DecodeString(response["data"].(string))
	if err != nil || !bytes.Contains(line, []byte(`"type":"directory"`)) {
		t.Fatal("Rust host did not see fixture directory")
	}
	dispatch("close", 2, "")
	post("grant", object{"action": "revoke", "grantId": active["grantId"]})
	post("manage", object{"action": "revoke", "deviceId": device})
	if _, err := p.Authenticate(ctx, device, key); err == nil {
		t.Fatal("device remained valid after revocation")
	}
	invite := post("invite", object{"action": "create"})["code"].(string)
	if _, err := p.PreviewInvite(ctx, invite); err != nil {
		t.Fatal(err)
	}
	second, err := p.RedeemInvite(ctx, invite, "Test invite", "linux", key)
	if err != nil {
		t.Fatal(err)
	}
	if other, err := p.RedeemInvite(ctx, invite, "Test invite", "linux", key); err != nil || other != second {
		t.Fatal("invite retry changed device")
	}
	post("manage", object{"action": "revoke", "deviceId": second})
}

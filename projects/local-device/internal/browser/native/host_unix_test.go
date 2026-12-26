//go:build darwin || linux

package native

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"time"
)

func TestNativeHostDelegatesRegistrationAndChromiumPipes(t *testing.T) {
	const id = "abcdefghijklmnopabcdefghijklmnop"
	const origin = "chrome-extension://" + id + "/"
	if os.Getenv("BORE_NATIVE_TEST_CHILD") == "1" {
		if Forward(origin) != nil {
			os.Exit(1)
		}
		os.Exit(0) // testing's normal stdout output would break framing
	}
	binary := os.Getenv("BORE_HOST_TEST_BINARY")
	if binary == "" {
		t.Skip("set BORE_HOST_TEST_BINARY to a built bore-host")
	}
	home, err := os.MkdirTemp("/tmp", "bore-native-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(home)
	t.Setenv("BORE_HOST_BINARY", binary)
	t.Setenv("HOME", home)
	t.Setenv("XDG_CONFIG_HOME", home)
	if err := Register("edge", id); err != nil {
		t.Fatal(err)
	}
	folder := "microsoft-edge"
	if runtime.GOOS == "darwin" {
		folder = "Library/Application Support/Microsoft Edge"
	}
	path := filepath.Join(home, folder, "NativeMessagingHosts", "ai.studio.browser.json")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var manifest struct {
		Path    string
		Origins []string `json:"allowed_origins"`
	}
	exe, err := os.Executable()
	if err != nil || json.Unmarshal(data, &manifest) != nil || manifest.Path != exe || len(manifest.Origins) != 1 || manifest.Origins[0] != origin {
		t.Fatalf("invalid launch manifest: %s, %v", data, err)
	}
	if err := Forward("unregister", "edge"); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(path); !os.IsNotExist(err) {
		t.Fatalf("registration still present: %v", err)
	}
	listener, err := Listen()
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	context.AfterFunc(ctx, func() { _ = listener.Close() })
	cmd := exec.CommandContext(ctx, exe, "-test.run=^TestNativeHostDelegatesRegistrationAndChromiumPipes$")
	cmd.Env = append(os.Environ(), "BORE_NATIVE_TEST_CHILD=1")
	in, err := cmd.StdinPipe()
	if err != nil {
		t.Fatal(err)
	}
	defer in.Close()
	out, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	socket, err := listener.Accept()
	if err != nil {
		t.Fatal(err)
	}
	defer socket.Close()
	const offer = `{"type":"offer","version":1}`
	const reply = `{"type":"approved","version":1}`
	if err := WriteMessage(in, []byte(offer)); err != nil {
		t.Fatal(err)
	}
	if data, err := ReadMessage(socket); err != nil || string(data) != offer {
		t.Fatalf("connector read %s (%v)", data, err)
	}
	if err := WriteMessage(socket, []byte(reply)); err != nil {
		t.Fatal(err)
	}
	if data, err := ReadMessage(out); err != nil || string(data) != reply {
		t.Fatalf("extension read %s (%v)", data, err)
	}
	in.Close()
	if err := cmd.Wait(); err != nil {
		t.Fatal(err)
	}
}

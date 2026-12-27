package executor

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"syscall"
	"time"
	"unicode/utf8"
)

const AgentFrameBytes = 32 * 1024 * 1024

var hostModelEnv []string

// CaptureHostModel runs once at connector startup, before launching any
// helper or browser. Only the Rust host receives the local model settings.
func CaptureHostModel() error {
	enabled := os.Getenv("BORE_MODEL_BASE_URL") != ""
	var values []string
	for _, key := range []string{"BORE_MODEL_BASE_URL", "BORE_MODEL_NAME", "BORE_MODEL_KEY"} {
		if value := os.Getenv(key); enabled && value != "" {
			values = append(values, key+"="+value)
		}
		if err := os.Unsetenv(key); err != nil {
			return err
		}
	}
	hostModelEnv = values
	return nil
}

// AgentBinary never searches the approved working directory or PATH for an
// executable. Developers can explicitly select a local build by absolute path.
func AgentBinary() string {
	binary := os.Getenv("BORE_HOST_BINARY")
	name := "bore-host"
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	if binary == "" && len(embeddedAgent) > 0 {
		cache, err := os.UserCacheDir()
		if err != nil {
			return ""
		}
		binary = installEmbeddedAgent(cache, name, embeddedAgent)
		if binary == "" {
			return ""
		}
	}
	if binary == "" {
		self, err := os.Executable()
		if err != nil {
			return ""
		}
		binary = filepath.Join(filepath.Dir(self), name)
	}
	if !filepath.IsAbs(binary) {
		return ""
	}
	info, err := os.Stat(binary)
	if err != nil || !info.Mode().IsRegular() || (runtime.GOOS != "windows" && info.Mode().Perm()&0111 == 0) {
		return ""
	}
	return binary
}

type HostProcess struct {
	stdin  io.WriteCloser
	output *os.File
	reader *bufio.Reader
	done   chan struct{}
	cancel context.CancelFunc
}

// StartHost uses the same process group / Windows job as the native executor.
// Credentials, chat data and model responses never appear in argv. Keep the
// desktop's own authentication environment out of the host and its tools.
func StartHost(parent context.Context, binary, workdir string) (*HostProcess, error) {
	if !filepath.IsAbs(binary) || !filepath.IsAbs(workdir) {
		return nil, errors.New("agent_unavailable")
	}
	ctx, cancel := context.WithCancel(parent)
	cmd := exec.CommandContext(ctx, binary, "stdio")
	cmd.Dir = workdir
	cmd.Env = append([]string{}, hostModelEnv...)
	for _, name := range []string{"BORE_HOST_MCP_CONFIG", "HOME", "PATH", "LANG", "LC_ALL", "USER", "LOGNAME", "SHELL", "TMPDIR", "SystemRoot", "ComSpec", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP"} {
		if value, ok := os.LookupEnv(name); ok {
			cmd.Env = append(cmd.Env, name+"="+value)
		}
	}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		cancel()
		return nil, err
	}
	// Keep the read end independent of Cmd.Wait: a host can exit immediately
	// after writing the last line, before its peer has read the response.
	output, child, err := os.Pipe()
	if err != nil {
		cancel()
		stdin.Close()
		return nil, err
	}
	defer child.Close()
	cmd.Stdout = child
	cleanup, afterStart, err := configureProcess(cmd)
	if err == nil {
		if runtime.GOOS != "windows" {
			// Rust starts each tool in its own process group. Give the host
			// time to drop those groups before hard-killing an unresponsive host.
			cmd.Cancel = func() error { return cmd.Process.Signal(syscall.SIGTERM) }
			cmd.WaitDelay = 2 * time.Second
		}
		err = cmd.Start()
		if err == nil {
			if err = afterStart(); err != nil {
				cmd.Process.Kill()
				cmd.Wait()
			}
		}
		if err != nil {
			cleanup()
		}
	}
	if err != nil {
		cancel()
		stdin.Close()
		output.Close()
		return nil, err
	}
	p := &HostProcess{stdin: stdin, output: output, reader: bufio.NewReaderSize(output, 64*1024), done: make(chan struct{}), cancel: cancel}
	go func() {
		defer close(p.done)
		defer cleanup()
		_ = cmd.Wait()
	}()
	return p, nil
}

func (p *HostProcess) Close() {
	p.cancel()
	p.stdin.Close()
	p.output.Close()
	<-p.done
}

func validLine(line []byte) bool {
	trimmed := bytes.TrimSpace(line)
	return len(trimmed) > 0 && trimmed[0] == '{' && !bytes.ContainsAny(line, "\r\n") && utf8.Valid(line) && json.Valid(line)
}

// Exchange is serialized by the connection. Never pass stderr or malformed
// host output (which might contain private values) back to the gateway.
func (p *HostProcess) Exchange(line []byte) ([]byte, error) {
	if len(line) > AgentFrameBytes {
		return nil, errors.New("agent_frame_too_large")
	}
	if !validLine(line) {
		return nil, errors.New("agent_frame_invalid")
	}
	if _, err := p.stdin.Write(append(line, '\n')); err != nil {
		return nil, errors.New("agent_execution_failed")
	}
	var reply []byte
	for {
		chunk, err := p.reader.ReadSlice('\n')
		if len(reply)+len(chunk) > AgentFrameBytes+1 {
			return nil, errors.New("agent_frame_too_large")
		}
		reply = append(reply, chunk...)
		if err == bufio.ErrBufferFull {
			continue
		}
		if err != nil {
			return nil, errors.New("agent_execution_failed")
		}
		reply = reply[:len(reply)-1]
		if !validLine(reply) {
			return nil, errors.New("agent_frame_invalid")
		}
		return reply, nil
	}
}

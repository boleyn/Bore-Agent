package native

import (
	"errors"
	"os"
	"os/exec"

	"fastgpt.local/local-device/internal/executor"
)

// Forward preserves connector-based manifests, including single-file packages.
// Only the Rust native messaging subcommand receives Chromium's binary pipes.
func Forward(args ...string) error {
	binary := executor.AgentBinary()
	if binary == "" {
		return errors.New("browser native host unavailable")
	}
	cmd := exec.Command(binary, append([]string{"browser-native-host"}, args...)...)
	if len(args) > 0 && args[0] != "register" && args[0] != "unregister" {
		cmd.Stdin, cmd.Stdout = os.Stdin, os.Stdout
	}
	cmd.Env = []string{}
	for _, key := range []string{"HOME", "XDG_CONFIG_HOME", "APPDATA", "USERPROFILE", "SystemRoot", "TEMP", "TMP", "TMPDIR"} {
		if value, ok := os.LookupEnv(key); ok {
			cmd.Env = append(cmd.Env, key+"="+value)
		}
	}
	configureHost(cmd)
	return cmd.Run()
}

func Register(browser, id string) error {
	executable, err := os.Executable()
	if err != nil {
		return err
	}
	return Forward("register", browser, id, "--launcher", executable)
}

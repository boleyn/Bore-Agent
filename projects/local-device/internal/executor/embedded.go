package executor

import (
	"bytes"
	"crypto/sha256"
	_ "embed"
	"fmt"
	"os"
	"path/filepath"
)

// Portable release builds map this empty file to the target's Rust executable
// via Go's build overlay. Development builds resolve the sibling binary instead.
//
//go:embed host.payload
var embeddedAgent []byte

// Install the exact embedded bytes under a content-addressed, per-user path.
// Never trust an existing cache entry based on its filename or permissions.
func installEmbeddedAgent(cache, name string, payload []byte) string {
	if !filepath.IsAbs(cache) || len(payload) == 0 {
		return ""
	}
	dir := filepath.Join(cache, "BoreAgent", fmt.Sprintf("%x", sha256.Sum256(payload)))
	if os.MkdirAll(dir, 0700) != nil {
		return ""
	}
	path := filepath.Join(dir, name)
	match := func() bool {
		info, err := os.Lstat(path)
		if err != nil || !info.Mode().IsRegular() || info.Size() != int64(len(payload)) {
			return false
		}
		existing, err := os.ReadFile(path)
		return err == nil && bytes.Equal(existing, payload)
	}
	if match() {
		return path
	}
	tmp, err := os.CreateTemp(dir, "host-*")
	if err != nil {
		return ""
	}
	defer os.Remove(tmp.Name())
	_, err = tmp.Write(payload)
	if err == nil {
		err = tmp.Chmod(0700)
	}
	if tmp.Close() != nil || err != nil {
		return ""
	}
	if os.Rename(tmp.Name(), path) != nil && !match() {
		return ""
	}
	return path
}

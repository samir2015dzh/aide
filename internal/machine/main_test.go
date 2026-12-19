package machine

import (
	"os"
	"testing"
)

// TestMain keeps the machines here from the user's own DSH Desktop (工单
// #303: a DSH session runs there): a test names its DSH home, or has none.
func TestMain(m *testing.M) {
	dir, err := os.MkdirTemp("", "aide-dsh-home-")
	if err != nil {
		panic(err)
	}
	os.Setenv("DSH_HOME", dir)
	code := m.Run()
	os.RemoveAll(dir)
	os.Exit(code)
}

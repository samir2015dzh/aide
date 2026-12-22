package machine

import (
	"os"
	"testing"
	"time"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// TestMain keeps the machines here from the user's own DSH Desktop (工单
// #303: a DSH session runs there): a test names its DSH home, or has none.
func TestMain(m *testing.M) {
	dir, err := os.MkdirTemp("", "aide-dsh-home-")
	if err != nil {
		panic(err)
	}
	os.Setenv("DSH_HOME", dir)
	// Nor does this computer's DSH Desktop count, open or not (工单 #307).
	dshnative.DesktopStarted = func() (time.Time, bool) { return time.Time{}, false }
	code := m.Run()
	os.RemoveAll(dir)
	os.Exit(code)
}

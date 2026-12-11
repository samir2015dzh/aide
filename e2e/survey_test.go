package e2e

import (
	"encoding/json"
	"os"
	"strconv"
	"testing"
	"time"
)

// TestSurveyWorld holds the download page's demo world (TestScreens, in
// Chinese) up for a while, for screenshots of the app's pages taken by hand
// (工单 #270's visual survey): AIDE_SURVEY_FIXTURE=<file> AIDE_SURVEY_HOLD=<seconds>.
// The world's fixture, as the desktop specs read it, goes to that file.
func TestSurveyWorld(t *testing.T) {
	file, secs := os.Getenv("AIDE_SURVEY_FIXTURE"), 0
	secs, _ = strconv.Atoi(os.Getenv("AIDE_SURVEY_HOLD"))
	if testing.Short() || file == "" || secs <= 0 {
		t.Skip("set AIDE_SURVEY_FIXTURE=<file> AIDE_SURVEY_HOLD=<seconds> to hold the demo world up")
	}
	f := demoWorld(t, demoScripts["zh"])
	b, _ := json.Marshal(f)
	if err := os.WriteFile(file, b, 0o644); err != nil {
		t.Fatal(err)
	}
	t.Logf("demo world up: %s", file)
	time.Sleep(time.Duration(secs) * time.Second)
}

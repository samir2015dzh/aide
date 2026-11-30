package machine

import (
	"bufio"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

const (
	unattendedRunningThreshold  = 10 * time.Minute
	unattendedFollowerThreshold = 5 * time.Minute
	safetyWindowDuration        = 5 * time.Minute
	safetyAlertRetention        = 10 * time.Minute
	safetyScanCooldown          = 5 * time.Second
	maxLogTailSeedBytes         = 256 << 10
)

type logOffset struct {
	offset int64
	size   int64
}

type burnMonitor struct {
	mu             sync.Mutex
	lastScanAt     time.Time
	offsets        map[string]logOffset
	riskCallTimes  []time.Time
	avalancheAt    time.Time
	burstAt        time.Time
	acknowledgedAt time.Time
}

// silentBurns gathers active unattended Antigravity session burn alerts and
// Safety Monitor escalation alerts without ever auto-killing sessions (工单 #215).
func (n *Machine) silentBurns(now time.Time) []*machinev1.SilentBurnAlert {
	if n == nil || n.sessions == nil {
		return nil
	}
	if now.IsZero() {
		now = time.Now()
	}

	var alerts []*machinev1.SilentBurnAlert
	var activeAgyID, activeAgyTitle string

	n.sessions.mu.Lock()
	ls := make([]*live, 0, len(n.sessions.live))
	for _, l := range n.sessions.live {
		ls = append(ls, l)
	}
	n.sessions.mu.Unlock()

	for _, l := range ls {
		ownerFollowing := n.sessions.following(l.id, "owner")
		l.mu.Lock()
		if l.row.Agent != "antigravity" {
			l.mu.Unlock()
			continue
		}
		st := l.row.Status
		title := l.row.Title
		ps := l.sess
		bgRunning := false
		if bg, ok := ps.(provider.Backgrounder); ok && bg.Background() {
			bgRunning = true
		}
		runningOrBg := turnActive(st) || bgRunning
		if runningOrBg && activeAgyID == "" {
			activeAgyID, activeAgyTitle = l.id, title
		}

		if ownerFollowing {
			l.unattendedSince = time.Time{}
			l.unattendedTurns = 0
			l.unattendedInTokens = 0
			l.unattendedOutTokens = 0
			l.unattendedCostUSD = 0
		}

		lastUser := l.lastUserAt
		if lastUser.IsZero() {
			lastUser = l.row.CreatedAt
		}
		unattendedSince := l.unattendedSince
		burnedTurns := l.unattendedTurns
		burnedIn := l.unattendedInTokens
		burnedOut := l.unattendedOutTokens
		burnedCost := l.unattendedCostUSD
		var progIn, progOut uint64
		var progCost float64
		if pu := l.row.Progress.GetUsage(); pu != nil {
			progIn = pu.GetInputTokens()
			progOut = pu.GetOutputTokens()
			progCost = pu.GetCostUsd()
		}
		turnCount := l.row.Progress.GetTurnCount()
		l.mu.Unlock()

		// 1a. Running or executing background work >= 10m since last UserMessage.
		if runningOrBg && !lastUser.IsZero() && now.Sub(lastUser) >= unattendedRunningThreshold {
			turns := burnedTurns
			if turns == 0 {
				turns = max(1, turnCount)
			}
			inTok, outTok, cost := burnedIn, burnedOut, burnedCost
			if inTok == 0 && outTok == 0 {
				inTok, outTok, cost = progIn, progOut, progCost
			}
			alerts = append(alerts, &machinev1.SilentBurnAlert{
				SessionId:          l.id,
				Title:              title,
				Agent:              "antigravity",
				Kind:               "unattended_session",
				UnattendedSince:    timestamppb.New(lastUser),
				BurnedInputTokens:  inTok,
				BurnedOutputTokens: outTok,
				BurnedTurns:        turns,
				CostUsd:            cost,
				Detail:             "running without owner input for >= 10m",
			})
			continue
		}

		// 1b. Consuming turns/tokens while !following(id, "owner") for >= 5m.
		if !ownerFollowing && !unattendedSince.IsZero() && now.Sub(unattendedSince) >= unattendedFollowerThreshold &&
			(burnedTurns > 0 || burnedIn+burnedOut > 0) &&
			(runningOrBg || st == sessionv1.SessionStatus_SESSION_STATUS_QUEUED || st == sessionv1.SessionStatus_SESSION_STATUS_PREPARING || now.Sub(lastUser) >= unattendedFollowerThreshold) {
			alerts = append(alerts, &machinev1.SilentBurnAlert{
				SessionId:          l.id,
				Title:              title,
				Agent:              "antigravity",
				Kind:               "unattended_session",
				UnattendedSince:    timestamppb.New(unattendedSince),
				BurnedInputTokens:  burnedIn,
				BurnedOutputTokens: burnedOut,
				BurnedTurns:        max(1, burnedTurns),
				CostUsd:            burnedCost,
				Detail:             "consuming quota in background while session is not open",
			})
		}
	}

	// 2. Read-only incremental scan of Antigravity CLI logs for Safety Monitor escalations.
	if sm := n.scanSafetyMonitor(now, activeAgyID, activeAgyTitle, false); sm != nil {
		alerts = append(alerts, sm)
	}

	return alerts
}

func (n *Machine) acknowledgeBurnForSession(sessionID string) {
	if n == nil {
		return
	}
	n.burnMon.mu.Lock()
	n.burnMon.acknowledgedAt = time.Now()
	n.burnMon.avalancheAt = time.Time{}
	n.burnMon.burstAt = time.Time{}
	n.burnMon.riskCallTimes = nil
	n.burnMon.mu.Unlock()

	if n.sessions != nil {
		n.sessions.mu.Lock()
		l := n.sessions.live[sessionID]
		n.sessions.mu.Unlock()
		if l != nil {
			l.mu.Lock()
			l.lastUserAt = time.Now()
			l.unattendedSince = time.Time{}
			l.unattendedTurns = 0
			l.unattendedInTokens = 0
			l.unattendedOutTokens = 0
			l.unattendedCostUSD = 0
			l.mu.Unlock()
		}
	}
}

func (n *Machine) scanSafetyMonitor(now time.Time, activeID, activeTitle string, force bool) *machinev1.SilentBurnAlert {
	n.burnMon.mu.Lock()
	defer n.burnMon.mu.Unlock()

	if force || n.burnMon.lastScanAt.IsZero() || now.Sub(n.burnMon.lastScanAt) >= safetyScanCooldown {
		n.burnMon.lastScanAt = now
		n.scanSafetyMonitorLocked(now)
	}

	// Prune sliding 5m window.
	cutoff := now.Add(-safetyWindowDuration)
	kept := n.burnMon.riskCallTimes[:0]
	for _, ts := range n.burnMon.riskCallTimes {
		if !ts.Before(cutoff) {
			kept = append(kept, ts)
		}
	}
	n.burnMon.riskCallTimes = kept

	var details []string
	var since time.Time
	var count uint32
	if !n.burnMon.avalancheAt.IsZero() && now.Sub(n.burnMon.avalancheAt) <= safetyAlertRetention && n.burnMon.avalancheAt.After(n.burnMon.acknowledgedAt) {
		details = append(details, "429_avalanche: Safety Monitor fallback escalation (parent sir_flash_lite failed, running it anyway)")
		since = n.burnMon.avalancheAt
		count = max(1, uint32(len(n.burnMon.riskCallTimes)))
	}
	if !n.burnMon.burstAt.IsZero() && now.Sub(n.burnMon.burstAt) <= safetyAlertRetention && n.burnMon.burstAt.After(n.burnMon.acknowledgedAt) {
		details = append(details, fmt.Sprintf("heavy_burst_or_sticky: %d severe_internal_risks_agy escalations within 5m", max(3, len(n.burnMon.riskCallTimes))))
		if since.IsZero() || n.burnMon.burstAt.Before(since) {
			since = n.burnMon.burstAt
		}
		count = max(count, uint32(max(3, len(n.burnMon.riskCallTimes))))
	}
	kindDetail := strings.Join(details, "; ")
	if kindDetail == "" {
		return nil
	}
	return &machinev1.SilentBurnAlert{
		SessionId:       activeID,
		Title:           activeTitle,
		Agent:           "antigravity",
		Kind:            "safety_monitor",
		UnattendedSince: timestamppb.New(since),
		BurnedTurns:     count,
		Detail:          kindDetail,
	}
}

func (n *Machine) scanSafetyMonitorLocked(now time.Time) {
	if n.burnMon.offsets == nil {
		n.burnMon.offsets = map[string]logOffset{}
	}
	folders := n.agyFolders()
	var logDirs []string
	addDir := func(d string) {
		if d == "" {
			return
		}
		if st, err := os.Stat(d); err == nil && st.IsDir() {
			if !slices.ContainsFunc(logDirs, func(x string) bool { return sameCleanPath(x, d) }) {
				logDirs = append(logDirs, d)
			}
		}
	}
	for _, f := range folders {
		addDir(filepath.Join(f, "log"))
		addDir(filepath.Join(f, "logs"))
		addDir(filepath.Join(filepath.Dir(f), "antigravity-cli", "log"))
		addDir(filepath.Join(filepath.Dir(f), "antigravity-cli", "logs"))
	}
	if len(logDirs) == 0 {
		return
	}

	type logCandidate struct {
		path string
		mod  time.Time
		size int64
	}
	var files []logCandidate
	for _, dir := range logDirs {
		entries, err := os.ReadDir(dir)
		if err != nil {
			continue
		}
		for _, ent := range entries {
			name := ent.Name()
			if ent.IsDir() || !strings.HasSuffix(name, ".log") {
				continue
			}
			full := filepath.Join(dir, name)
			lst, err := os.Lstat(full)
			if err != nil || lst.Mode()&os.ModeSymlink != 0 || !lst.Mode().IsRegular() {
				continue
			}
			if now.Sub(lst.ModTime()) > safetyAlertRetention {
				continue
			}
			files = append(files, logCandidate{path: full, mod: lst.ModTime(), size: lst.Size()})
		}
	}
	slices.SortFunc(files, func(a, b logCandidate) int { return b.mod.Compare(a.mod) })
	if len(files) > 4 {
		files = files[:4]
	}

	for _, fc := range files {
		prev, seen := n.burnMon.offsets[fc.path]
		startOff := prev.offset
		if !seen {
			if fc.size > maxLogTailSeedBytes {
				startOff = fc.size - maxLogTailSeedBytes
			} else {
				startOff = 0
			}
		} else if fc.size < prev.offset {
			startOff = 0 // rotated or truncated
		}
		if fc.size == startOff {
			continue
		}
		f, err := os.Open(fc.path)
		if err != nil {
			continue
		}
		if startOff > 0 {
			_, _ = f.Seek(startOff, io.SeekStart)
		}
		reader := bufio.NewReader(io.LimitReader(f, maxLogTailSeedBytes))
		var readBytes int64
		for {
			line, rerr := reader.ReadString('\n')
			readBytes += int64(len(line))
			if line != "" {
				n.inspectSafetyLogLineLocked(line, now)
			}
			if rerr != nil {
				break
			}
		}
		_ = f.Close()
		n.burnMon.offsets[fc.path] = logOffset{
			offset: min(fc.size, startOff+readBytes),
			size:   fc.size,
		}
	}
}

func (n *Machine) inspectSafetyLogLineLocked(line string, now time.Time) {
	if strings.Contains(line, "parent sir_flash_lite failed, running it anyway") {
		n.burnMon.avalancheAt = now
	}
	if strings.Contains(line, "severe_internal_risks_agy") {
		n.burnMon.riskCallTimes = append(n.burnMon.riskCallTimes, now)
		cutoff := now.Add(-safetyWindowDuration)
		cnt := 0
		for _, ts := range n.burnMon.riskCallTimes {
			if !ts.Before(cutoff) {
				cnt++
			}
		}
		if cnt >= 3 {
			n.burnMon.burstAt = now
		}
	}
}

package claude

import (
	"cmp"
	"encoding/json"
	"slices"
	"strings"
	"time"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Work left running in the background (工单 #276). Claude Code runs a
// background command, a Monitor or a background subagent on after the turn
// that started it; when one ends it tells the conversation and, between
// turns, begins a turn by itself to go on with it. Aide follows that work
// from Claude Code's own messages: background_tasks_changed lists all of it
// after each change (replace, not add up), task_started and
// task_notification stand in for it with a CLI that does not send it. While
// some runs, the session's idle process is kept (provider.Backgrounder):
// stopping it stops the work, and nothing would wake the session.
//
// A turn Claude Code begins by itself is reported (EventWake) before its
// first output, so it is a turn here like any other. Should Claude Code not
// begin one within wakeGrace of saying that some work ended, Aide begins it,
// with a message saying what ended: the session goes on either way.

// wakeGrace is how long after background work ended, between turns, Claude
// Code is given to begin its turn before Aide begins one.
var wakeGrace = 10 * time.Second

// bgTask is a task the main conversation left running in the background.
type bgTask struct{ id, desc string }

// Background reports whether work the agent left running in the background
// goes on (provider.Backgrounder).
func (s *session) Background() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return len(s.bg) > 0
}

type taskLine struct {
	TaskID         string `json:"task_id"`
	Description    string `json:"description"`
	Status         string `json:"status"`
	Summary        string `json:"summary"`
	IsBackgrounded *bool  `json:"is_backgrounded"`
	ParentTaskID   string `json:"parent_task_id"`
	Ambient        bool   `json:"ambient"`
	SkipTranscript bool   `json:"skip_transcript"`
	State          string `json:"state"`
	Tasks          []struct {
		TaskID       string `json:"task_id"`
		Description  string `json:"description"`
		ParentTaskID string `json:"parent_task_id"`
		Ambient      bool   `json:"ambient"`
	} `json:"tasks"`
}

// background takes a system line about background work; false: it is not
// one.
func (s *session) background(subtype string, b []byte) bool {
	switch subtype {
	case "background_tasks_changed", "task_started", "task_notification", "session_state_changed":
	default:
		return false
	}
	var t taskLine
	if json.Unmarshal(b, &t) != nil {
		return true
	}
	s.mu.Lock()
	before := slices.Clone(s.bg)
	switch subtype {
	case "background_tasks_changed":
		s.bgListed = true
		s.bg = s.bg[:0:0]
		for _, x := range t.Tasks {
			// What a subagent of its own leaves running ends with it and
			// is its own; housekeeping is not work.
			if !x.Ambient && x.ParentTaskID == "" {
				s.bg = append(s.bg, bgTask{x.TaskID, x.Description})
			}
		}
	case "task_started":
		if !s.bgListed && t.IsBackgrounded != nil && *t.IsBackgrounded && !t.Ambient && t.ParentTaskID == "" && t.TaskID != "" {
			s.bg = append(slices.DeleteFunc(s.bg, func(x bgTask) bool { return x.id == t.TaskID }), bgTask{t.TaskID, t.Description})
		}
	case "task_notification":
		if !s.bgListed {
			s.bg = slices.DeleteFunc(s.bg, func(x bgTask) bool { return x.id == t.TaskID })
		}
		if !s.inTurn && !t.Ambient && !t.SkipTranscript && t.ParentTaskID == "" {
			s.endedLocked(t)
		}
	case "session_state_changed":
		if t.State == "running" && !s.inTurn {
			s.mu.Unlock()
			s.wake()
			return true
		}
	}
	changed := !slices.Equal(before, s.bg)
	tasks := descriptions(s.bg)
	s.mu.Unlock()
	if changed {
		s.emit(provider.Event{Kind: provider.EventBackground, Tasks: tasks})
	}
	return true
}

func descriptions(bg []bgTask) []string {
	out := make([]string, 0, len(bg))
	for _, t := range bg {
		out = append(out, cmp.Or(strings.TrimSpace(t.desc), t.id))
	}
	return out
}

// endedLocked notes, between turns, that background work ended: what the
// turn Claude Code begins for it is woken by, and Aide's own turn for it
// should Claude Code begin none. Caller holds s.mu.
func (s *session) endedLocked(t taskLine) {
	what := strings.TrimSpace(t.Summary)
	if what == "" {
		what = strings.TrimSpace(cmp.Or(t.Description, t.TaskID))
		if t.Status != "" {
			what += " (" + t.Status + ")"
		}
	}
	s.ended = append(s.ended, what)
	if s.wakeTimer == nil {
		grace := s.wakeGraceDur
		if grace == 0 {
			grace = wakeGrace
		}
		s.wakeTimer = time.AfterFunc(grace, s.wakeItself)
	}
}

// wake reports the turn Claude Code began by itself, between turns, before
// its output. Nothing when a turn runs.
func (s *session) wake() {
	s.mu.Lock()
	if s.inTurn {
		s.mu.Unlock()
		return
	}
	s.inTurn, s.interrupted = true, false
	what := s.takeEndedLocked()
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventWake, Text: what})
}

// wakeItself begins the turn Claude Code did not begin when its
// background work ended: a message saying what ended, for it to go on.
func (s *session) wakeItself() {
	s.mu.Lock()
	s.wakeTimer = nil
	if s.inTurn || len(s.ended) == 0 {
		s.ended = nil
		s.mu.Unlock()
		return
	}
	select {
	case <-s.closing:
		s.mu.Unlock()
		return
	default:
	}
	what := s.takeEndedLocked()
	s.inTurn, s.interrupted = true, false
	s.sent++
	s.mu.Unlock()
	s.emit(provider.Event{Kind: provider.EventWake, Text: what})
	text := "[Aide] Work you left running in the background ended: " + what +
		". Go on with what was left to do after it; if nothing is, say so."
	if err := s.writeUser(provider.Input{Text: text}); err != nil {
		s.log.Warn("could not wake the session for its background work", "err", err)
	}
}

// takeEndedLocked is what ended, said once, and stops Aide's own wake.
// Caller holds s.mu.
func (s *session) takeEndedLocked() string {
	what := strings.Join(s.ended, "; ")
	s.ended = nil
	if s.wakeTimer != nil {
		s.wakeTimer.Stop()
		s.wakeTimer = nil
	}
	return what
}

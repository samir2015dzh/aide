package claude

import (
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strings"

	"github.com/samir2015dzh/aide/internal/provider"
)

// Claude Code names its conversation itself, and Aide follows it
// (所有者 2026-12-18 裁定，工单 #292 跟进):
//
//   - a rename (/rename, or rename_session) comes as a system line
//     session_title_changed and is the session's title from then on;
//   - the title Claude Code makes up from the first prompt (stored in its
//     transcript, with no line said) is asked for with the
//     generate_session_title control request, which answers with the
//     title it stored or is making; it replaces only Aide's default title.
//
// Claude Code also says the title it holds as it starts, before it answers
// initialize: that is no change and is not followed, so a name the owner
// gave in Aide while it was not running stays. A rename in Aide goes to
// Claude Code (SetTitle), and its echo is no change either.

// titleInit and titleAsk are the request ids of initialize and of the
// title asked for.
const (
	titleInit = "aide-init"
	titleAsk  = "aide-title"
)

// titleChanged handles a session_title_changed line.
func (s *session) titleChanged(title string) {
	title = strings.TrimSpace(title)
	s.mu.Lock()
	ready := s.titleReady
	mine := false
	if i := slices.Index(s.myTitles, title); i >= 0 {
		s.myTitles = slices.Delete(s.myTitles, i, i+1)
		mine = true
	}
	s.mu.Unlock()
	if !ready || mine || title == "" {
		return
	}
	s.emit(provider.Event{Kind: provider.EventTitle, Text: title})
}

// titleResponse handles the answer to initialize or to the title asked
// for; whether it was one of them.
func (s *session) titleResponse(raw json.RawMessage) bool {
	var resp struct {
		Subtype   string `json:"subtype"`
		RequestID string `json:"request_id"`
		Response  struct {
			Title *string `json:"title"`
		} `json:"response"`
	}
	if json.Unmarshal(raw, &resp) != nil {
		return false
	}
	switch resp.RequestID {
	case titleInit:
		s.mu.Lock()
		s.titleReady = true
		s.mu.Unlock()
		return true
	case titleAsk:
		if resp.Subtype == "success" && resp.Response.Title != nil {
			if t := strings.TrimSpace(*resp.Response.Title); t != "" {
				s.emit(provider.Event{Kind: provider.EventTitle, Text: t, Generated: true})
			}
		}
		return true
	}
	return false
}

// askTitle asks Claude Code for the title it makes up from the session's
// first prompt (the one it makes by itself: no second request to the
// model). A prompt too short to title from gets none.
func (s *session) askTitle(prompt string) error {
	prompt = strings.TrimSpace(prompt)
	if len([]rune(prompt)) < 10 {
		return nil
	}
	return s.write(map[string]any{"type": "control_request", "request_id": titleAsk,
		"request": map[string]any{"subtype": "generate_session_title", "description": prompt, "persist": true}})
}

// SetTitle names the conversation in Claude Code (its own lists, and the
// title it says when it starts again).
func (s *session) SetTitle(_ context.Context, title string) error {
	title = strings.TrimSpace(title)
	if title == "" {
		return nil
	}
	s.mu.Lock()
	s.reqSeq++
	id := fmt.Sprintf("aide-rename-%d", s.reqSeq)
	s.myTitles = append(s.myTitles, title)
	s.mu.Unlock()
	err := s.write(map[string]any{"type": "control_request", "request_id": id,
		"request": map[string]any{"subtype": "rename_session", "title": title, "source": "host"}})
	if err != nil {
		s.mu.Lock()
		if i := slices.Index(s.myTitles, title); i >= 0 {
			s.myTitles = slices.Delete(s.myTitles, i, i+1)
		}
		s.mu.Unlock()
	}
	return err
}

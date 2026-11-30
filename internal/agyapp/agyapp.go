// Package agyapp reads the conversations the Antigravity app keeps on this
// computer (工单 #184; docs/antigravity-sessions.md), for the owner to see
// them in Aide beside the sessions Aide started. Read only: it opens the
// app's files read-only and writes nothing, needs none of the app's
// credentials, and does not need the app running.
//
// The app keeps, under ~/.gemini/antigravity:
//
//   - conversations/<id>.db: SQLite (WAL); a table of steps (step_type,
//     step_payload: protobuf without a published schema) holds the owner's
//     messages (step type 14) and the replies (15), each with its time;
//     trajectory_metadata_blob the folder it works in;
//   - annotations/<id>.pbtxt: protobuf text, with its title;
//   - brain/<id>/.system_generated/logs/transcript_full.jsonl (or
//     transcript.jsonl): a plain JSON log of its steps.
//
// The field numbers inside a step are not published: they were read off
// the app's files (as the MIT-licensed antigravity-session-export reads
// them). So the database is read first, the plain log when it can't be,
// and a conversation neither can be read from is still listed, with why,
// never shown garbled. Older versions' conversations/<id>.pb files are
// encrypted: listed so, never decrypted.
package agyapp

import (
	"bufio"
	"bytes"
	"database/sql"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"google.golang.org/protobuf/encoding/protowire"
	"google.golang.org/protobuf/types/known/timestamppb"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"

	_ "modernc.org/sqlite"
)

// ErrNoSession: the app keeps no conversation by that id here.
var ErrNoSession = errors.New("the Antigravity app has no such conversation here")

// Folder is the app's folder for a home folder.
func Folder(home string) string { return filepath.Join(home, ".gemini", "antigravity") }

// FolderFor is the app's folder for a process with environment env: under
// GEMINI_HOME as there (as the ACP server's, internal/provider/acp), else
// under this process's home folder's .gemini; "" when there is none.
func FolderFor(env []string) string {
	dir := ""
	for _, e := range env {
		if v, ok := strings.CutPrefix(e, "GEMINI_HOME="); ok && v != "" {
			dir = v
		}
	}
	if dir == "" {
		home, err := os.UserHomeDir()
		if err != nil || home == "" {
			return ""
		}
		return Folder(home)
	}
	return filepath.Join(dir, "antigravity")
}

// The step types of the owner's messages and the replies.
const (
	userInputStep       = 14
	plannerResponseStep = 15
)

// idRE: the app names a conversation's files by a UUID. Nothing else is
// taken for one (so an id never leaves the app's folders).
var idRE = regexp.MustCompile(`^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$`)

var transcriptNames = []string{"transcript_full.jsonl", "transcript.jsonl"}

// turn is one message of a conversation.
type turn struct {
	user bool
	text string
	at   time.Time
}

// conv is one conversation as read.
type conv struct {
	id, title, cwd string
	source, err    string
	turns          []turn
	modified       time.Time
}

// files are where one conversation's files are, those it has.
type files struct {
	db, pb, transcript, annotation string
}

// find lists the conversations in folder, by id.
func find(folder string) map[string]*files {
	out := map[string]*files{}
	get := func(id string) *files {
		if out[id] == nil {
			out[id] = &files{}
		}
		return out[id]
	}
	for _, ext := range []string{".db", ".pb"} {
		ms, _ := filepath.Glob(filepath.Join(folder, "conversations", "*"+ext))
		for _, m := range ms {
			id := strings.TrimSuffix(filepath.Base(m), ext)
			if !idRE.MatchString(id) {
				continue
			}
			if ext == ".db" {
				get(id).db = m
			} else {
				get(id).pb = m
			}
		}
	}
	dirs, _ := os.ReadDir(filepath.Join(folder, "brain"))
	for _, d := range dirs {
		if !d.IsDir() || !idRE.MatchString(d.Name()) {
			continue
		}
		for _, name := range transcriptNames {
			p := filepath.Join(folder, "brain", d.Name(), ".system_generated", "logs", name)
			if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
				get(d.Name()).transcript = p
				break
			}
		}
	}
	for id, f := range out {
		p := filepath.Join(folder, "annotations", id+".pbtxt")
		if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
			f.annotation = p
		}
	}
	return out
}

// List is the app's conversations in folder, newest activity first.
func List(folder string) []*machinev1.AntigravitySession {
	var out []*machinev1.AntigravitySession
	for id, f := range find(folder) {
		out = append(out, describe(read(id, f)))
	}
	slices.SortStableFunc(out, func(a, b *machinev1.AntigravitySession) int {
		if c := b.LastActivityAt.AsTime().Compare(a.LastActivityAt.AsTime()); c != 0 {
			return c
		}
		return strings.Compare(a.SessionId, b.SessionId)
	})
	return out
}

// Read is one of them and its conversation, oldest first.
func Read(folder, id string) (*machinev1.AntigravitySession, []*sessionv1.SessionEvent, error) {
	if !idRE.MatchString(id) {
		return nil, nil, ErrNoSession
	}
	f := find(folder)[id]
	if f == nil {
		return nil, nil, ErrNoSession
	}
	c := read(id, f)
	evs := make([]*sessionv1.SessionEvent, 0, len(c.turns))
	for i, t := range c.turns {
		ev := &sessionv1.SessionEvent{Seq: uint64(i + 1)}
		if !t.at.IsZero() {
			ev.Ts = timestamppb.New(t.at)
		}
		if t.user {
			ev.Kind = &sessionv1.SessionEvent_UserMessage{UserMessage: &sessionv1.UserMessage{Text: t.text}}
		} else {
			ev.Kind = &sessionv1.SessionEvent_AgentMessage{AgentMessage: &sessionv1.AgentMessage{Text: t.text}}
		}
		evs = append(evs, ev)
	}
	return describe(c), evs, nil
}

func describe(c *conv) *machinev1.AntigravitySession {
	s := &machinev1.AntigravitySession{SessionId: c.id, Title: c.title, Cwd: c.cwd, Source: c.source, Error: c.err, Turns: uint32(len(c.turns))}
	var first, last time.Time
	for _, t := range c.turns {
		if t.at.IsZero() {
			continue
		}
		if first.IsZero() || t.at.Before(first) {
			first = t.at
		}
		if t.at.After(last) {
			last = t.at
		}
	}
	if last.IsZero() { // its messages carry no times: when its files last changed
		last = c.modified
	}
	if first.IsZero() {
		first = last
	}
	if !first.IsZero() {
		s.CreatedAt = timestamppb.New(first)
	}
	if !last.IsZero() {
		s.LastActivityAt = timestamppb.New(last)
	}
	return s
}

// cache keeps what was read of each conversation while its files stay as
// they were (the owner's page lists them every 15 s).
var cache = struct {
	sync.Mutex
	m map[string]cached
}{m: map[string]cached{}}

type cached struct {
	stamp string
	c     *conv
}

// stamp is what changes when any of a conversation's files does.
func stamp(f *files) string {
	var b strings.Builder
	for _, p := range []string{f.db, f.db + "-wal", f.pb, f.transcript, f.annotation} {
		if p == "" {
			continue
		}
		if st, err := os.Stat(p); err == nil {
			fmt.Fprintf(&b, "%s:%d:%d;", p, st.Size(), st.ModTime().UnixNano())
		}
	}
	return b.String()
}

// modified is when its files last changed.
func modified(f *files) time.Time {
	var t time.Time
	for _, p := range []string{f.db, f.db + "-wal", f.pb, f.transcript} {
		if p == "" {
			continue
		}
		if st, err := os.Stat(p); err == nil && st.ModTime().After(t) {
			t = st.ModTime()
		}
	}
	return t
}

func read(id string, f *files) *conv {
	key := stamp(f)
	cache.Lock()
	if c, ok := cache.m[id]; ok && c.stamp == key {
		cache.Unlock()
		return c.c
	}
	cache.Unlock()
	c := &conv{id: id, modified: modified(f)}
	var why []string
	if f.db != "" {
		turns, cwd, err := readDB(f.db)
		if err == nil && len(turns) > 0 {
			c.turns, c.cwd, c.source = turns, cwd, "db"
		} else {
			if err == nil {
				err = errors.New("no messages found in it")
			}
			why = append(why, "conversation database: "+err.Error())
			c.cwd = cwd
		}
	}
	if c.source == "" && f.transcript != "" {
		turns, cwd, err := readTranscript(f.transcript)
		if err == nil && len(turns) > 0 {
			c.turns, c.source = turns, "transcript"
			if c.cwd == "" {
				c.cwd = cwd
			}
		} else {
			if err == nil {
				err = errors.New("no messages found in it")
			}
			why = append(why, "transcript: "+err.Error())
		}
	}
	if c.source == "" && f.pb != "" && f.db == "" && f.transcript == "" {
		why = append(why, "an older version's encrypted conversation file")
	}
	if c.source == "" {
		if len(why) == 0 {
			why = append(why, "no conversation file")
		}
		c.err = strings.Join(why, "; ")
	}
	if f.annotation != "" {
		c.title = annotationTitle(f.annotation)
	}
	if c.title == "" {
		for _, t := range c.turns {
			if t.user {
				c.title = firstLine(t.text)
				break
			}
		}
	}
	cache.Lock()
	cache.m[id] = cached{stamp: key, c: c}
	cache.Unlock()
	return c
}

// readDB reads a conversation database read-only: its messages in order,
// and the folder it works in.
func readDB(path string) ([]turn, string, error) {
	// With the app running its WAL is there, and a read-only connection
	// reads through it. Without, a read-only connection would still make
	// the WAL's files in the app's folder; nothing writes the database
	// then, so it is read as immutable, which makes none.
	mode := "mode=ro"
	if _, err := os.Stat(path + "-wal"); errors.Is(err, os.ErrNotExist) {
		mode = "immutable=1"
	}
	db, err := sql.Open("sqlite", "file:"+path+"?"+mode+"&_pragma=query_only(1)&_pragma=busy_timeout(2000)")
	if err != nil {
		return nil, "", err
	}
	defer db.Close()
	db.SetMaxOpenConns(1)
	tables, err := tableNames(db)
	if err != nil {
		return nil, "", err
	}
	cwd := ""
	if tables["trajectory_metadata_blob"] {
		var blob []byte
		if db.QueryRow(`SELECT data FROM trajectory_metadata_blob WHERE id='main'`).Scan(&blob) == nil {
			cwd = workspaceOf(blob)
		}
	}
	table, order := "", "rowid"
	names := make([]string, 0, len(tables))
	for t := range tables {
		names = append(names, t)
	}
	slices.Sort(names)
	for _, t := range names {
		cols, err := columns(db, t)
		if err != nil {
			continue
		}
		if cols["step_type"] && cols["step_payload"] {
			table = t
			if cols["idx"] {
				order = `"idx"`
			}
			break
		}
	}
	if table == "" {
		return nil, cwd, errors.New("no table of steps (step_type, step_payload): this version's format can't be read yet")
	}
	rows, err := db.Query(`SELECT step_type, step_payload FROM ` + quote(table) + ` ORDER BY ` + order)
	if err != nil {
		return nil, cwd, err
	}
	defer rows.Close()
	var out []turn
	for rows.Next() {
		var kind sql.NullInt64
		var payload []byte
		if err := rows.Scan(&kind, &payload); err != nil {
			return nil, cwd, err
		}
		if t, ok := stepTurn(int(kind.Int64), payload); ok {
			out = append(out, t)
		}
	}
	return out, cwd, rows.Err()
}

func tableNames(db *sql.DB) (map[string]bool, error) {
	rows, err := db.Query(`SELECT name FROM sqlite_master WHERE type='table'`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]bool{}
	for rows.Next() {
		var n string
		if err := rows.Scan(&n); err != nil {
			return nil, err
		}
		out[n] = true
	}
	return out, rows.Err()
}

func columns(db *sql.DB, table string) (map[string]bool, error) {
	rows, err := db.Query(`SELECT name FROM pragma_table_info(?)`, table)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := map[string]bool{}
	for rows.Next() {
		var n string
		if err := rows.Scan(&n); err != nil {
			return nil, err
		}
		out[n] = true
	}
	return out, rows.Err()
}

func quote(id string) string { return `"` + strings.ReplaceAll(id, `"`, `""`) + `"` }

// stepTurn is the message a step holds, if it is one of the owner's (in
// field 19: its text in field 2, else 1) or a reply (in field 20: field 1,
// else 8); its time is field 5's field 1 (a Timestamp).
func stepTurn(kind int, payload []byte) (turn, bool) {
	var nested protowire.Number
	var texts []protowire.Number
	switch kind {
	case userInputStep:
		nested, texts = 19, []protowire.Number{2, 1}
	case plannerResponseStep:
		nested, texts = 20, []protowire.Number{1, 8}
	default:
		return turn{}, false
	}
	inner, ok := bytesField(payload, nested)
	if !ok {
		return turn{}, false
	}
	text := ""
	for _, n := range texts {
		if b, ok := bytesField(inner, n); ok && utf8.Valid(b) {
			if text = strings.TrimSpace(string(b)); text != "" {
				break
			}
		}
	}
	if text == "" {
		return turn{}, false
	}
	t := turn{user: kind == userInputStep, text: text}
	if meta, ok := bytesField(payload, 5); ok {
		if ts, ok := bytesField(meta, 1); ok {
			t.at = timestampOf(ts)
		}
	}
	return t, true
}

// bytesField is the first length-delimited field number n in a protobuf
// message; false when there is none, or the message can't be parsed.
func bytesField(b []byte, n protowire.Number) ([]byte, bool) {
	for len(b) > 0 {
		num, typ, l := protowire.ConsumeTag(b)
		if l < 0 {
			return nil, false
		}
		b = b[l:]
		if num == n && typ == protowire.BytesType {
			v, l := protowire.ConsumeBytes(b)
			if l < 0 {
				return nil, false
			}
			return v, true
		}
		l = protowire.ConsumeFieldValue(num, typ, b)
		if l < 0 {
			return nil, false
		}
		b = b[l:]
	}
	return nil, false
}

// timestampOf reads a google.protobuf.Timestamp's seconds (1) and nanos
// (2); zero when it has no seconds.
func timestampOf(b []byte) time.Time {
	var secs, nanos uint64
	for len(b) > 0 {
		num, typ, l := protowire.ConsumeTag(b)
		if l < 0 {
			break
		}
		b = b[l:]
		if typ == protowire.VarintType {
			v, l := protowire.ConsumeVarint(b)
			if l < 0 {
				break
			}
			switch num {
			case 1:
				secs = v
			case 2:
				nanos = v
			}
			b = b[l:]
			continue
		}
		l = protowire.ConsumeFieldValue(num, typ, b)
		if l < 0 {
			break
		}
		b = b[l:]
	}
	if secs == 0 || nanos >= 1e9 {
		return time.Time{}
	}
	return time.Unix(int64(secs), int64(nanos))
}

// workspaceOf is the folder a conversation works in, from its metadata:
// a file:// URI in field 7, or in field 1's field 1 or 2.
func workspaceOf(blob []byte) string {
	if b, ok := bytesField(blob, 7); ok {
		if p := filePath(string(b)); p != "" {
			return p
		}
	}
	if inner, ok := bytesField(blob, 1); ok {
		for _, n := range []protowire.Number{1, 2} {
			if b, ok := bytesField(inner, n); ok {
				if p := filePath(string(b)); p != "" {
					return p
				}
			}
		}
	}
	return ""
}

// windowsDrive: a file URI's path on Windows ("/C:/…").
var windowsDrive = regexp.MustCompile(`^/[A-Za-z]:`)

// filePath is the local path a file:// URI names; "" for anything else.
func filePath(uri string) string {
	if !strings.HasPrefix(uri, "file://") {
		return ""
	}
	u, err := url.Parse(uri)
	if err != nil || u.Path == "" {
		return ""
	}
	p := u.Path
	if windowsDrive.MatchString(p) {
		return strings.ReplaceAll(p[1:], "/", `\`)
	}
	if u.Host != "" && u.Host != "localhost" { // a UNC path
		return `\\` + u.Host + strings.ReplaceAll(p, "/", `\`)
	}
	return p
}

// transcriptStep is the part of a line of the plain log read.
type transcriptStep struct {
	Type      string          `json:"type"`
	Source    string          `json:"source"`
	Content   json.RawMessage `json:"content"`
	Response  json.RawMessage `json:"response"`
	CreatedAt json.RawMessage `json:"created_at"`
	Created2  json.RawMessage `json:"createdAt"`
}

var userRequest = regexp.MustCompile(`(?s)<USER_REQUEST>(.*?)</USER_REQUEST>`)

// readTranscript reads the plain log: the owner's own messages
// (USER_INPUT from USER_EXPLICIT; what the app wrapped around them left
// out) and the replies; and the first folder (file:// URI) its first lines
// name.
func readTranscript(path string) ([]turn, string, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, "", err
	}
	defer f.Close()
	rd := bufio.NewReaderSize(f, 1<<20)
	var out []turn
	cwd := ""
	for n := 1; ; n++ {
		line, err := rd.ReadBytes('\n')
		if len(bytes.TrimSpace(line)) > 0 {
			var s transcriptStep
			if json.Unmarshal(line, &s) != nil {
				return nil, cwd, fmt.Errorf("line %d is not JSON: this version's format can't be read yet", n)
			}
			if cwd == "" && n <= 50 {
				var v any
				if json.Unmarshal(line, &v) == nil {
					cwd = filePath(uriIn(v))
				}
			}
			content := s.Content
			if len(content) == 0 || string(content) == "null" {
				content = s.Response
			}
			text := jsonText(content)
			at := jsonTime(s.CreatedAt)
			if at.IsZero() {
				at = jsonTime(s.Created2)
			}
			switch {
			case s.Type == "USER_INPUT" && s.Source == "USER_EXPLICIT":
				if ms := userRequest.FindAllStringSubmatch(text, -1); len(ms) > 0 {
					var parts []string
					for _, m := range ms {
						if p := strings.TrimSpace(m[1]); p != "" {
							parts = append(parts, p)
						}
					}
					text = strings.Join(parts, "\n\n")
				}
				if text != "" {
					out = append(out, turn{user: true, text: text, at: at})
				}
			case (s.Type == "PLANNER_RESPONSE" || s.Type == "CORTEX_STEP_TYPE_PLANNER_RESPONSE") && text != "":
				out = append(out, turn{text: text, at: at})
			}
		}
		if errors.Is(err, io.EOF) {
			return out, cwd, nil
		}
		if err != nil {
			return nil, cwd, err
		}
	}
}

// jsonText is the text a log field holds: a string; an object's text,
// value, response, content or userResponse; a list's, a line each.
func jsonText(raw json.RawMessage) string {
	var v any
	if len(raw) == 0 || json.Unmarshal(raw, &v) != nil {
		return ""
	}
	return textOf(v)
}

func textOf(v any) string {
	switch v := v.(type) {
	case string:
		return strings.TrimSpace(v)
	case map[string]any:
		for _, k := range []string{"text", "value", "response", "content", "userResponse"} {
			if x, ok := v[k]; ok {
				if t := textOf(x); t != "" {
					return t
				}
			}
		}
	case []any:
		var parts []string
		for _, x := range v {
			if t := textOf(x); t != "" {
				parts = append(parts, t)
			}
		}
		return strings.Join(parts, "\n")
	}
	return ""
}

// jsonTime reads a time as the log writes it: RFC 3339, {seconds, nanos},
// or seconds or milliseconds since 1970.
func jsonTime(raw json.RawMessage) time.Time {
	var v any
	if len(raw) == 0 || json.Unmarshal(raw, &v) != nil {
		return time.Time{}
	}
	num := func(f float64) time.Time {
		if f <= 0 {
			return time.Time{}
		}
		if f > 1e10 {
			return time.UnixMilli(int64(f))
		}
		return time.UnixMilli(int64(f * 1000))
	}
	switch v := v.(type) {
	case string:
		if t, err := time.Parse(time.RFC3339Nano, strings.TrimSpace(v)); err == nil {
			return t
		}
	case float64:
		return num(v)
	case map[string]any:
		secs, _ := v["seconds"].(float64)
		if s, ok := v["seconds"].(string); ok {
			fmt.Sscan(s, &secs)
		}
		nanos, _ := v["nanos"].(float64)
		if secs > 0 {
			return time.Unix(int64(secs), int64(nanos))
		}
	}
	return time.Time{}
}

// uriIn is the first file:// URI anywhere in a decoded JSON value.
func uriIn(v any) string {
	switch v := v.(type) {
	case string:
		if strings.HasPrefix(v, "file://") {
			return v
		}
	case map[string]any:
		keys := make([]string, 0, len(v))
		for k := range v {
			keys = append(keys, k)
		}
		slices.Sort(keys)
		for _, k := range keys {
			if u := uriIn(v[k]); u != "" {
				return u
			}
		}
	case []any:
		for _, x := range v {
			if u := uriIn(x); u != "" {
				return u
			}
		}
	}
	return ""
}

// annotationTitle is the title in an annotations file (protobuf text:
// title: "…").
var titleRE = regexp.MustCompile(`\btitle\s*:\s*"((?:\\.|[^"\\])*)"`)

func annotationTitle(path string) string {
	b, err := os.ReadFile(path)
	if err != nil || len(b) > 1<<20 {
		return ""
	}
	m := titleRE.FindSubmatch(b)
	if m == nil {
		return ""
	}
	return strings.TrimSpace(unescapeText(string(m[1])))
}

// unescapeText undoes protobuf text format's string escapes (\n, \", \\,
// octal and hex bytes), so a title in any script reads as written.
func unescapeText(s string) string {
	if !strings.Contains(s, `\`) {
		return s
	}
	var out []byte
	for i := 0; i < len(s); i++ {
		c := s[i]
		if c != '\\' || i+1 >= len(s) {
			out = append(out, c)
			continue
		}
		i++
		switch e := s[i]; e {
		case 'n':
			out = append(out, '\n')
		case 't':
			out = append(out, '\t')
		case 'r':
			out = append(out, '\r')
		case 'x':
			v, n := 0, 0
			for n < 2 && i+1 < len(s) && isHex(s[i+1]) {
				i++
				v = v*16 + hexVal(s[i])
				n++
			}
			out = append(out, byte(v))
		case '0', '1', '2', '3', '4', '5', '6', '7':
			v := int(e - '0')
			for n := 1; n < 3 && i+1 < len(s) && s[i+1] >= '0' && s[i+1] <= '7'; n++ {
				i++
				v = v*8 + int(s[i]-'0')
			}
			out = append(out, byte(v))
		default:
			out = append(out, e)
		}
	}
	if !utf8.Valid(out) {
		return s
	}
	return string(out)
}

func isHex(c byte) bool { return c >= '0' && c <= '9' || c >= 'a' && c <= 'f' || c >= 'A' && c <= 'F' }

func hexVal(c byte) int {
	switch {
	case c >= 'a':
		return int(c-'a') + 10
	case c >= 'A':
		return int(c-'A') + 10
	}
	return int(c - '0')
}

// firstLine is a text's first line that isn't blank, at most 120
// characters.
func firstLine(s string) string {
	for _, l := range strings.Split(s, "\n") {
		if l = strings.TrimSpace(l); l != "" {
			if r := []rune(l); len(r) > 120 {
				return string(r[:120])
			}
			return l
		}
	}
	return ""
}

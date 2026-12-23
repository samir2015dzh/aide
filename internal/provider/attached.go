package provider

import (
	"path"
	"regexp"
	"strconv"
	"strings"

	sessionv1 "github.com/samir2015dzh/aide/gen/go/aide/session/v1"
)

// AttachedList starts the list of a message's files, after its words, by the
// paths they are saved under on the agent's machine: "- path (type, size)"
// each (the clients leave it out of the words they show).
const AttachedList = "[Aide] Attached files, saved on this machine outside the worktree:"

// ShownAsImage is how the text listing attached files marks an image the
// agent is also shown; an agent that turns out to take no images drops it.
const ShownAsImage = ", shown as an image"

var attachedRE = regexp.MustCompile(`^- (.+) \(([^\s(),]+), ([0-9.]+) (bytes|KiB|MiB)(` + ShownAsImage + `)?\)$`)

// AttachedFiles are the files the list ending text names, for a transcript
// that keeps a message's text alone: their sizes as rounded there. None when
// text ends with no such list.
func AttachedFiles(text string) []*sessionv1.AttachmentInfo {
	_, list, ok := strings.Cut(text[max(0, strings.LastIndex(text, AttachedList)):], AttachedList+"\n")
	if !ok {
		return nil
	}
	var out []*sessionv1.AttachmentInfo
	for _, line := range strings.Split(strings.TrimSpace(list), "\n") {
		m := attachedRE.FindStringSubmatch(line)
		if m == nil {
			return nil // not Aide's list: the person's own words
		}
		size, _ := strconv.ParseFloat(m[3], 64)
		switch m[4] {
		case "KiB":
			size *= 1 << 10
		case "MiB":
			size *= 1 << 20
		}
		out = append(out, &sessionv1.AttachmentInfo{
			Name: path.Base(strings.ReplaceAll(m[1], `\`, "/")), Path: m[1], MediaType: m[2], Size: uint64(size), Image: m[5] != "",
		})
	}
	return out
}

package dshnative

import "strings"

// How a DSH model reads in a list (工单 #226). A router's models (a custom
// provider such as magpie) are named by their IDs only, and an ID carries
// the route ahead of the model ("deepseek/deepseek-v4-pro",
// "workbuddy-2/cn:deepseek-v4.1-flash", "group/deepseek-v4.1"): the route is
// how DSH reaches it, kept as the value sent, not what the list shows. A
// list names each provider first (工单 #117), then the model.

// SplitRoute is a model ID as its route and its model ("workbuddy-2/cn" and
// "deepseek-v4.1-flash"); route "" when it has none. Model tag suffixes like
// ":free", ":70b", or ":0" (OpenRouter/Ollama/Bedrock) are kept on the model.
func SplitRoute(id string) (route, model string) {
	slash := strings.LastIndexByte(id, '/')
	if slash >= 0 {
		if slash == len(id)-1 {
			return "", id
		}
		prefix := strings.TrimRight(id[:slash], "/:")
		tail := id[slash+1:]
		if colon := strings.IndexByte(tail, ':'); colon > 0 && colon < len(tail)-1 {
			seg, rest := tail[:colon], tail[colon+1:]
			if isRouteSegment(seg) && !isModelTag(rest) {
				if prefix != "" {
					return prefix + "/" + seg, rest
				}
				return seg, rest
			}
		}
		return prefix, tail
	}
	if colon := strings.IndexByte(id, ':'); colon > 0 && colon < len(id)-1 {
		seg, rest := id[:colon], id[colon+1:]
		if isRouteSegment(seg) && !isModelTag(rest) {
			return seg, rest
		}
	}
	return "", id
}

func isRouteSegment(seg string) bool {
	return seg != "" && !strings.ContainsAny(seg, ".-")
}

func isModelTag(s string) bool {
	t := strings.ToLower(strings.TrimSpace(s))
	if t == "" {
		return false
	}
	allDigits := true
	for i := 0; i < len(t); i++ {
		if t[i] < '0' || t[i] > '9' {
			allDigits = false
			break
		}
	}
	if allDigits {
		return true
	}
	head := t
	if idx := strings.IndexAny(t, "-_:"); idx >= 0 {
		head = t[:idx]
	}
	switch head {
	case "free", "beta", "latest", "thinking", "extended", "nitro", "floor",
		"online", "preview", "exacto", "instruct", "chat", "vision", "base",
		"mini", "fp16", "fp8", "bf16", "int8", "int4":
		return true
	}
	// Parameter size tags like "70b", "1.5b", "8x7b", "32b-instruct-q4_k_m"
	// or quantization tags like "q4_k_m", "q8_0".
	if len(head) >= 2 && head[0] == 'q' && head[1] >= '0' && head[1] <= '9' {
		return true
	}
	if len(head) >= 2 && head[0] >= '0' && head[0] <= '9' {
		last := head[len(head)-1]
		if last == 'b' || last == 'm' || last == 'k' {
			ok := true
			for i := 0; i < len(head)-1; i++ {
				c := head[i]
				if !((c >= '0' && c <= '9') || c == '.' || c == 'x') {
					ok = false
					break
				}
			}
			if ok {
				return true
			}
		}
	}
	return false
}

// ModelName is a model as a list names it after its provider: the name DSH
// gives it, unless that is only its ID (or none); else its ID without its
// route.
func ModelName(id, name string) string {
	if name = strings.TrimSpace(name); name != "" && name != id && !strings.Contains(name, "/") {
		return name
	}
	_, m := SplitRoute(id)
	return m
}

// NamedModel is a model of a list: its provider, its ID, the name DSH gives
// it ("" for none).
type NamedModel struct {
	Provider, ID, Name string
}

// ModelNames names the models of a list by ModelName; where two of one
// provider would read alike, each says its route after it, the route's
// first part when that tells them apart ("deepseek-v4.1-flash
// (workbuddy-2)"), else all of it.
func ModelNames(ms []NamedModel) []string {
	names := make([]string, len(ms))
	for i, m := range ms {
		names[i] = ModelName(m.ID, m.Name)
	}
	for _, whole := range []bool{false, true} {
		seen := map[string]int{}
		for i, m := range ms {
			seen[m.Provider+"\x00"+names[i]]++
		}
		alike := false
		for i, m := range ms {
			if seen[m.Provider+"\x00"+names[i]] < 2 {
				continue
			}
			alike = true
			route, _ := SplitRoute(m.ID)
			if !whole {
				route, _, _ = strings.Cut(route, "/")
				route, _, _ = strings.Cut(route, ":")
			}
			if route != "" {
				names[i] = ModelName(m.ID, m.Name) + " (" + route + ")"
			}
		}
		if !alike {
			break
		}
	}
	return names
}

package dshnative

import "strings"

// How a DSH model reads in a list (工单 #226). A router's models (a custom
// provider such as magpie) are named by their IDs only, and an ID carries
// the route ahead of the model ("deepseek/deepseek-v4-pro",
// "workbuddy-2/cn:deepseek-v4.1-flash", "group/deepseek-v4.1"): the route is
// how DSH reaches it, kept as the value sent, not what the list shows. A
// list names each provider first (工单 #117), then the model.

// SplitRoute is a model ID as its route and its model ("workbuddy-2/cn" and
// "deepseek-v4.1-flash"); route "" when it has none.
func SplitRoute(id string) (route, model string) {
	i := strings.LastIndexAny(id, "/:")
	if i < 0 || i == len(id)-1 {
		return "", id
	}
	return strings.TrimRight(id[:i], "/:"), id[i+1:]
}

// ModelName is a model as a list names it after its provider: the name DSH
// gives it, unless that is only its ID (or none); else its ID without its
// route.
func ModelName(id, name string) string {
	if name = strings.TrimSpace(name); name != "" && name != id && !strings.ContainsAny(name, "/:") {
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

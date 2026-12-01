package dshnative

import (
	"reflect"
	"testing"
)

// 工单 #226: a router's models read without their route; DSH's own names
// stand; two of one provider that would read alike say their route.
func TestModelNames(t *testing.T) {
	for _, c := range []struct{ id, name, want string }{
		{"deepseek-v4.1-flash", "DeepSeek-V4.1-Flash", "DeepSeek-V4.1-Flash"},
		{"deepseek/deepseek-v4-pro", "deepseek/deepseek-v4-pro", "deepseek-v4-pro"},
		{"workbuddy-2/cn:deepseek-v4.1-flash", "", "deepseek-v4.1-flash"},
		{"group/deepseek-v4.1", "group/deepseek-v4.1", "deepseek-v4.1"},
		{"deepseek-v4-pro", "", "deepseek-v4-pro"},
		{"odd/", "", "odd/"},
	} {
		if got := ModelName(c.id, c.name); got != c.want {
			t.Errorf("ModelName(%q, %q) = %q, want %q", c.id, c.name, got, c.want)
		}
	}
	got := ModelNames([]NamedModel{
		{"deepseek-account", "deepseek-v4.1-flash", "DeepSeek-V4.1-Flash"},
		{"magpie", "deepseek/deepseek-v4.1-flash", "deepseek/deepseek-v4.1-flash"},
		{"magpie", "workbuddy-2/cn:deepseek-v4.1-flash", ""},
		{"magpie", "deepseek/deepseek-v4-pro", ""},
		{"other", "x/deepseek-v4-pro", ""}, // another provider's: apart
		{"r", "a/b:m", ""},
		{"r", "a/c:m", ""}, // the route's first part alike: all of it
	})
	want := []string{
		"DeepSeek-V4.1-Flash",
		"deepseek-v4.1-flash (deepseek)",
		"deepseek-v4.1-flash (workbuddy-2)",
		"deepseek-v4-pro",
		"deepseek-v4-pro",
		"m (a/b)",
		"m (a/c)",
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %q\nwant %q", got, want)
	}
}

package agytools

import (
	"context"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// Env configures workspace roots, permission gates, spill storage, and explicit
// .antigravityignore access tracing for Antigravity batch tools.
type Env struct {
	WorkDir          string
	ProjectDir       string
	AllowVerify      bool
	AllowVerifyFn    func(context.Context) bool
	AllowWriteFn     func(context.Context) bool
	SpillDir         string
	OnExplicitIgnore func(relPath, tool string)
}

// RegisterMCPTools registers batch_search, apply_edits, and quick_outline onto
// srv using mcp.AddTool.
func RegisterMCPTools(srv *mcp.Server, env Env) {
	mcp.AddTool(srv, &mcp.Tool{
		Name:  "batch_search",
		Title: "Batch workspace search",
		Description: "Prefer batch_search to batch independent searches in one call instead of issuing sequential single-query searches (combine quick_outline to inspect symbol outlines before reading whole files, and apply_edits to apply multi-file edits atomically). " +
			"Executes 1..20 concurrent text, regex, glob, fuzzy path, or strict read-only git queries inside the workspace with water-filled inline output <= 8800 bytes.",
		InputSchema: map[string]any{
			"type":     "object",
			"required": []string{"queries"},
			"properties": map[string]any{
				"queries": map[string]any{
					"type":        "array",
					"description": "1 to 20 independent search queries executed concurrently.",
					"items": map[string]any{
						"type":     "object",
						"required": []string{"pattern"},
						"properties": map[string]any{
							"type": map[string]any{
								"type":        "string",
								"enum":        []string{"text", "regex", "glob", "fuzzy", "git"},
								"description": "Search engine: literal text (default), regex, file glob, fuzzy path, or read-only git.",
							},
							"pattern": map[string]any{
								"type":        "string",
								"description": "Search pattern, glob expression, fuzzy query, or read-only git arguments (e.g. 'status --short', 'log -n 5 --oneline').",
							},
							"path": map[string]any{
								"type":        "string",
								"description": "Optional workspace-relative file or directory scope.",
							},
							"glob": map[string]any{
								"type":        "string",
								"description": "Optional file glob filter for text/regex queries (e.g. '*.go', '**/*.{ts,tsx}').",
							},
							"case_sensitive": map[string]any{
								"type":        "boolean",
								"description": "Case-sensitive matching for text/regex queries (default false).",
							},
							"context_lines": map[string]any{
								"type":        "integer",
								"description": "Surrounding context lines for content mode (0..10, default 1).",
							},
							"max_results": map[string]any{
								"type":        "integer",
								"description": "Maximum matches returned for this query (1..200, default 30).",
							},
							"output_mode": map[string]any{
								"type":        "string",
								"enum":        []string{"content", "files_with_matches", "count"},
								"description": "Result format: content (numbered lines), files_with_matches, or count.",
							},
						},
					},
				},
			},
		},
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in BatchSearchInput) (*mcp.CallToolResult, any, error) {
		out, err := BatchSearch(ctx, env, in)
		if err != nil {
			return nil, nil, err
		}
		return textResult(out), nil, nil
	})

	mcp.AddTool(srv, &mcp.Tool{
		Name:  "apply_edits",
		Title: "Atomic multi-file edits",
		Description: "Prefer apply_edits to apply multi-file edits atomically in one call (pair with batch_search to batch independent searches in one call and quick_outline to inspect symbol outlines before reading whole files). " +
			"Validates all files and hunks 100% in memory first (if any hunk conflicts or misses, zero files are written to disk and a 20-line numbered closest-region snippet is returned), commits atomically with rollback, and optionally runs verify.",
		InputSchema: map[string]any{
			"type":     "object",
			"required": []string{"edits"},
			"properties": map[string]any{
				"edits": map[string]any{
					"description": "Array (or JSON-encoded array string) of file edits: [{\"path\": \"...\", \"hunks\": [{\"target\": \"...\", \"replacement\": \"...\", \"start_line\": 1, \"end_line\": 10, \"replace_all\": false}], \"create\": \"...\", \"overwrite\": false}]. Specify non-empty hunks XOR create.",
				},
				"dry_run": map[string]any{
					"type":        "boolean",
					"description": "Validate all edits in memory without writing any files to disk.",
				},
				"verify": map[string]any{
					"type":        "string",
					"description": "Optional verification shell command run in WorkDir after edits commit (requires shell/full-access permission).",
				},
				"verify_timeout_sec": map[string]any{
					"type":        "integer",
					"description": "Timeout in seconds for verify command (default 60).",
				},
			},
		},
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in ApplyEditsInput) (*mcp.CallToolResult, any, error) {
		out, err := ApplyEdits(ctx, env, in)
		if err != nil {
			return nil, nil, err
		}
		return textResult(out), nil, nil
	})

	mcp.AddTool(srv, &mcp.Tool{
		Name:  "quick_outline",
		Title: "Symbol outlines with line ranges",
		Description: "Prefer quick_outline to inspect symbol outlines before reading whole files (pair with batch_search to batch independent searches in one call and apply_edits to apply multi-file edits atomically). " +
			"Extracts 1-based [startLine-endLine] symbol outlines for 1..40 files (Go, TS/JS/TSX/JSX, Python, Rust, Kotlin/Java/C/C++/C#/Swift/Dart, Markdown, YAML/JSON, Shell) within an 8800-byte water-filled budget.",
		InputSchema: map[string]any{
			"type":     "object",
			"required": []string{"paths"},
			"properties": map[string]any{
				"paths": map[string]any{
					"type":        "array",
					"description": "1 to 40 workspace-relative file paths to outline.",
					"items": map[string]any{
						"type": "string",
					},
				},
			},
		},
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in QuickOutlineInput) (*mcp.CallToolResult, any, error) {
		out, err := QuickOutline(ctx, env, in)
		if err != nil {
			return nil, nil, err
		}
		return textResult(out), nil, nil
	})
}

func textResult(s string) *mcp.CallToolResult {
	return &mcp.CallToolResult{
		Content: []mcp.Content{&mcp.TextContent{Text: s}},
	}
}

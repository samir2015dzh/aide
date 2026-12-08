package machine

import (
	"context"
	"fmt"
	"os"
	"strings"
	"time"

	"connectrpc.com/connect"

	machinev1 "github.com/samir2015dzh/aide/gen/go/aide/machine/v1"
	"github.com/samir2015dzh/aide/internal/provider"
)

// RunMiniAssistant executes an ephemeral, out-of-band Explain or Translate call
// using a lightweight model without adding any message to or mutating the main
// session's context (工单 #268).
func (n *Machine) RunMiniAssistant(ctx context.Context, req *machinev1.RunMiniAssistantRequest) (*machinev1.RunMiniAssistantResponse, error) {
	if req == nil || strings.TrimSpace(req.SelectedText) == "" {
		return nil, cerr(connect.CodeInvalidArgument, "selected_text is required")
	}
	action := strings.ToLower(strings.TrimSpace(req.Action))
	if action != "explain" && action != "translate" {
		return nil, cerr(connect.CodeInvalidArgument, "action must be explain or translate (got %q)", req.Action)
	}

	// Pick engine & account from the referenced session (read-only), or fallback
	// to the first available engine on this machine.
	agent, account := "", ""
	if sid := strings.TrimSpace(req.SessionId); sid != "" {
		if r, err := n.st.Session(sid); err == nil && r != nil {
			agent, account = r.Agent, r.Account
		}
	}
	if agent == "" {
		agent = n.firstAvailableAgent()
	}
	if agent == "" {
		return nil, cerr(connect.CodeFailedPrecondition, "no coding agent is available on this machine for Mini Assistant")
	}
	prov := n.provider(agent)
	if prov == nil {
		return nil, cerr(connect.CodeFailedPrecondition, "agent %q is not available on this machine", agent)
	}

	lightModel := n.pickLightweightModel(agent)
	prompt := buildMiniAssistantPrompt(action, req.SelectedText, req.TargetLanguage, req.ContextExcerpt)

	scratch, err := os.MkdirTemp("", "aide-mini-assistant-*")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(scratch)

	spec := provider.StartSpec{
		WorkDir:   scratch,
		TempDir:   scratch,
		Prompt:    prompt,
		Model:     lightModel,
		Ephemeral: true,
		Gate: func(_ context.Context, _ provider.ToolAction) provider.Decision {
			return provider.Decision{Allow: false, Reason: "mini assistant is read-only and does not use tools"}
		},
	}
	var release func()
	if extra, rel, err := n.accountEnv(agent, account); err == nil {
		release = rel
		spec.Env = append(os.Environ(), extra...)
	}
	if release != nil {
		defer release()
	}

	runCtx, cancel := context.WithTimeout(ctx, 45*time.Second)
	defer cancel()
	start := time.Now()
	ps, err := prov.Start(runCtx, spec)
	if err != nil {
		return nil, cerr(connect.CodeUnavailable, "mini assistant failed to start %s: %v", agent, err)
	}
	defer ps.Close()

	var result strings.Builder
	var draft strings.Builder
	for {
		select {
		case <-runCtx.Done():
			return nil, cerr(connect.CodeDeadlineExceeded, "mini assistant timed out")
		case ev, ok := <-ps.Events():
			if !ok {
				goto done
			}
			switch ev.Kind {
			case provider.EventAgentDraft:
				draft.WriteString(ev.Text)
			case provider.EventAgentMessage:
				if strings.TrimSpace(ev.Text) != "" {
					if result.Len() > 0 {
						result.WriteString("\n")
					}
					result.WriteString(strings.TrimSpace(ev.Text))
				}
			case provider.EventTurnCompleted:
				if ev.IsError {
					return nil, cerr(connect.CodeInternal, "mini assistant error: %s", cmpOr(ev.Text, "turn failed"))
				}
				if result.Len() == 0 && strings.TrimSpace(ev.Text) != "" {
					result.WriteString(strings.TrimSpace(ev.Text))
				}
				goto done
			}
		}
	}
done:
	finalText := strings.TrimSpace(result.String())
	if finalText == "" {
		finalText = strings.TrimSpace(draft.String())
	}
	return &machinev1.RunMiniAssistantResponse{
		Result: finalText,
		Agent:  agent,
		Model:  lightModel,
		Millis: uint32(time.Since(start).Milliseconds()),
	}, nil
}

func (n *Machine) firstAvailableAgent() string {
	n.mu.Lock()
	defer n.mu.Unlock()
	for _, name := range AgentNames() {
		if info, ok := n.infos[name]; ok && info.Available {
			return name
		}
	}
	for name := range n.cfg.Providers {
		return name
	}
	return ""
}

func (n *Machine) pickLightweightModel(agent string) string {
	n.mu.Lock()
	info := n.infos[agent]
	n.mu.Unlock()
	keywords := []string{"haiku", "mini", "flash", "nano", "lite", "small", "fast"}
	for _, kw := range keywords {
		for _, m := range info.Models {
			if strings.Contains(strings.ToLower(m.ID), kw) || strings.Contains(strings.ToLower(m.Name), kw) {
				return m.ID
			}
		}
	}
	return ""
}

func buildMiniAssistantPrompt(action, selected, targetLang, excerpt string) string {
	selected = strings.TrimSpace(selected)
	if action == "translate" {
		lang := strings.TrimSpace(targetLang)
		if lang == "" {
			lang = "简体中文"
		}
		var sb strings.Builder
		sb.WriteString(fmt.Sprintf("请将以下选中的文本准确、自然地翻译为%s。不要调用任何工具，直接给出翻译结果：\n\n```\n%s\n```", lang, selected))
		return sb.String()
	}
	var sb strings.Builder
	sb.WriteString("请用简洁清晰的语言解释以下选中的内容（术语、代码含义或要点）。不要调用任何工具，直接给出解释：\n\n")
	sb.WriteString("```\n" + selected + "\n```")
	if strings.TrimSpace(excerpt) != "" {
		sb.WriteString("\n\n参考上下文片段：\n" + clipLine(excerpt, 500))
	}
	return sb.String()
}

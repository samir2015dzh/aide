// The app's two languages (as the Android and iPhone apps' t()): Simplified Chinese when the system's language is
// Chinese, else English. Strings stay beside the code that says them, in both languages.

import { i18n } from '@kit.LocalizationKit';
import { Timestamp } from '../core/gen/wkt';
import { Failure, FailureKind, Session, SessionStatus } from '../core/gen/session';

let chinese: boolean | null = null;

export function isChinese(): boolean {
  if (chinese === null) {
    try {
      chinese = i18n.System.getSystemLanguage().startsWith('zh');
    } catch (e) {
      chinese = true;
    }
  }
  return chinese;
}

export function t(en: string, zh: string): string {
  return isChinese() ? zh : en;
}

/** A session's state in a word, as the other apps say it. */
export function stateWord(s: Session): string {
  switch (s.status) {
    case SessionStatus.SESSION_STATUS_QUEUED: return t('Queued', '排队中');
    case SessionStatus.SESSION_STATUS_PREPARING: return t('Preparing', '准备中');
    case SessionStatus.SESSION_STATUS_RUNNING: return t('Working', '进行中');
    case SessionStatus.SESSION_STATUS_IDLE: return t('Done', '已完成');
    case SessionStatus.SESSION_STATUS_WAITING_INPUT: return t('Needs you', '等你回答');
    case SessionStatus.SESSION_STATUS_CRASHED: return t('Failed', '失败');
    case SessionStatus.SESSION_STATUS_ARCHIVED: return t('Archived', '已归档');
    default: return t('State unknown', '状态未知');
  }
}

/** "3 分钟前": how long ago, in a few words. */
export function agoText(at: Timestamp | null): string {
  if (at === null || at.seconds === 0) return '';
  const secs = Math.max(0, Math.floor(Date.now() / 1000) - at.seconds);
  if (secs < 60) return t('just now', '刚刚');
  if (secs < 3600) return t(`${Math.floor(secs / 60)} min ago`, `${Math.floor(secs / 60)} 分钟前`);
  if (secs < 86400) return t(`${Math.floor(secs / 3600)} h ago`, `${Math.floor(secs / 3600)} 小时前`);
  return t(`${Math.floor(secs / 86400)} d ago`, `${Math.floor(secs / 86400)} 天前`);
}

/** A failure in words by its kind (its own text stays folded away, 工单 #139 P12). */
export function failureWords(f: Failure | null): string {
  switch (f === null ? 0 : f.kind) {
    case FailureKind.FAILURE_KIND_AUTH: return t('Not logged in on that machine', '它在那台机器上没登录');
    case FailureKind.FAILURE_KIND_QUOTA: return t('Out of quota', '额度已用完');
    case FailureKind.FAILURE_KIND_RATE_LIMIT: return t('Rate limited', '模型服务限流');
    case FailureKind.FAILURE_KIND_PROVIDER_ERROR: return t('The model\'s service failed', '模型服务出错');
    case FailureKind.FAILURE_KIND_NETWORK: return t('Network error', '网络出错');
    case FailureKind.FAILURE_KIND_CONTEXT_OVERFLOW: return t('The context is full', '上下文已满');
    case FailureKind.FAILURE_KIND_INTERRUPTED: return t('Interrupted', '已打断');
    case FailureKind.FAILURE_KIND_AGENT_CRASHED: return t('The agent stopped unexpectedly', 'Agent 进程意外退出');
    case FailureKind.FAILURE_KIND_TIMEOUT: return t('Took too long', '超过时长上限');
    case FailureKind.FAILURE_KIND_START_FAILED: return t('The agent didn\'t start', 'Agent 没能启动');
    default: return t('This turn didn\'t finish', '这一轮没完成');
  }
}

/** A coding agent as people call it. */
export function agentTitle(name: string): string {
  switch (name) {
    case 'claude': return 'Claude Code';
    case 'codex': return 'Codex';
    case 'deepseek': return 'DSH';
    case 'gemini': return 'Gemini CLI';
    case 'antigravity': return 'Antigravity';
    case 'codebuddy': return 'WorkBuddy';
    case 'copilot': return 'GitHub Copilot';
    case 'opencode': return 'OpenCode';
    case 'qwen': return 'Qwen Code';
    case 'kimi': return 'Kimi CLI';
    default: return name;
  }
}

/** The owner role's own words not for people (as the other apps' looksInternal, 工单 #235). */
export function looksInternal(text: string): boolean {
  const id = new RegExp('\\b[cmgs]_[0-9a-z]{10,}\\b', 'i');
  const system = new RegExp('dial tcp|i/o timeout|\\bEOF\\b|context deadline exceeded|context canceled|rpc error|panic:|goroutine \\d|exit status \\d|no such file or directory|connection refused|connection reset|yamux|h2:|tls:|x509', 'i');
  return id.test(text) || system.test(text) || text.split(': ').length > 3;
}

/** What a failure means, in the person's words (the other apps' humanError, 工单 #223 / #235). */
export function humanError(code: string, reason: string, message: string): string {
  if (reason === 'wrong_password') return t('Wrong account or password.', '账号或密码不对。');
  if (reason === 'no_host_online') {
    return t('None of your machines is online to keep the conversation: start Aide on one.', '你的机器都不在线，没地方存这段对话：先在一台机器上打开 Aide。');
  }
  switch (code) {
    case 'permission_denied':
      if (message.indexOf('setup code') >= 0) return t('Wrong setup code.', '设置码不对。');
      return t('Wrong account or password.', '账号或密码不对。');
    case 'unavailable':
    case 'deadline_exceeded':
      return t('Can\'t reach the server: check its address and the network.', '连不上服务器：检查地址和网络。');
    case 'unimplemented':
      return t('The server\'s Aide is older and doesn\'t know this yet: update it.', '服务器上的 Aide 版本较旧，还不支持这个操作：请更新它。');
    case 'already_exists':
      return t('This phone is already signed in.', '这台手机已经登录了。');
    default:
      break;
  }
  if (message === '' || looksInternal(message)) {
    return t('Something went wrong and this didn\'t go through. Try again.', '出了点问题，这一步没做成，可以再试一次。');
  }
  return message;
}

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

/** True when a session crashed or ended its last turn with a non-interrupted failure. */
export function turnFailed(s: Session): boolean {
  if (s.status === SessionStatus.SESSION_STATUS_CRASHED) return true;
  if (s.status !== SessionStatus.SESSION_STATUS_IDLE) return false;
  const f = s.progress === null ? null : s.progress.lastFailure;
  return f !== null && f.kind !== FailureKind.FAILURE_KIND_INTERRUPTED;
}

/** A session's state in a word, as the other apps say it. */
export function stateWord(s: Session): string {
  switch (s.status) {
    case SessionStatus.SESSION_STATUS_QUEUED: return t('Queued', '排队中');
    case SessionStatus.SESSION_STATUS_PREPARING: return t('Preparing', '准备中');
    case SessionStatus.SESSION_STATUS_RUNNING: return t('Working', '进行中');
    case SessionStatus.SESSION_STATUS_IDLE: return turnFailed(s) ? t('Failed', '失败') : t('Done', '已完成');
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
  const id = new RegExp('\\b[cmgs]_[0-9a-z_]{10,}\\b', 'i');
  const system = new RegExp('dial tcp|i/o timeout|\\bEOF\\b|context deadline exceeded|context canceled|rpc error|panic:|goroutine \\d|exit status \\d|no such file or directory|connection refused|connection reset|yamux|h2:|tls:|x509', 'i');
  return id.test(text) || system.test(text) || text.split(': ').length > 3;
}

function reasonWords(reason: string): string {
  switch (reason) {
    case 'wrong_password': return t('Wrong account or password.', '账号或密码不对。');
    case 'not_execution_machine': return t('This device cannot be an execution machine.', '这台设备不能作为执行机器。');
    case 'not_set_up': return t('Aide is not set up yet.', 'Aide 还没有设置好。');
    case 'signed_out': return t('This account is signed out on this device: sign in again.', '这台设备上的账号已经登出：请重新登录。');
    case 'no_relay': return t('No server (relay) is set up yet.', '还没有配置服务器（中继）。');
    case 'relay_busy': return t('The server (relay) has too many connections open for this device: quit Aide and open it again, then retry.', '这台设备在服务器（中继）上打开的连接太多了：退出 Aide 再打开，然后重试。');
    case 'relay_too_big': return t('This is too large for the server (relay): make it shorter, then try again.', '内容太大，服务器（中继）不收：删短一些再试。');
    case 'machine_older': return t('Aide on that machine is older and doesn\'t know this yet: update it there, then try again.', '那台机器上的 Aide 版本较旧，还不认识这个操作：请更新后再试。');
    case 'no_host_online': return t('None of your machines is online to keep the conversation: start Aide on one.', '你的机器都不在线，没地方存这段对话：先在一台机器上打开 Aide。');
    case 'no_room_host_online': return t('None of your machines is online to keep the room: start Aide on one.', '没有在线的机器能负责这个房间：先在一台机器上打开 Aide。');
    case 'cannot_sign_charter': return t('This device can\'t give this room its permissions: it is not one of your devices.', '这台设备不能给这个房间发许可：它不是你的设备。');
    case 'her_access_whole': return t('Her\'s access is whole and doesn\'t expire: turn Her off to end it.', 'Her 的授权是完整且不过期的：要结束请关掉 Her。');
    case 'name_length': return t('A name is 1 to 64 bytes.', '名字要在 1 到 64 个字节之间。');
    case 'icon_needs_picture': return t('The "picture" icon needs a picture.', '选了“图片”做图标，需要先选一张图片。');
    case 'bad_session_id': return t('That session id is not right.', '会话编号不对。');
    case 'session_no_machine': return t('No machine keeps this session.', '找不到保存这个会话的机器。');
    case 'claude_not_set_up': return t('Claude Code is not set up on this machine.', '这台机器上还没有设置 Claude Code。');
    case 'claude_cli_missing': return t('Claude Code\'s command line is not installed on this machine.', '这台机器上没有安装 Claude Code 命令行。');
    case 'machine_paused': return t('You paused this machine: resume it to hand it work.', '这台机器已被你暂停：恢复后才能派活。');
    case 'agent_paused': return t('You paused this agent on that machine: resume it first.', '这个 Agent 在那台机器上已被你暂停：恢复后才能派活。');
    case 'agent_paused_until': return t('This agent is paused on that machine for now.', '这个 Agent 在那台机器上暂时被暂停了。');
    case 'agent_unavailable': return t('That agent can\'t be used on this machine right now.', '这个 Agent 在那台机器上现在用不了。');
    case 'project_missing': return t('That project does not exist on this machine.', '这台机器上找不到这个项目。');
    case 'project_gone': return t('That project is gone.', '这个项目已经不在了。');
    case 'session_archived': return t('This conversation is archived (read-only): unarchive it to go on.', '这条对话已归档（只读）：先取消归档再续聊。');
    case 'turn_in_progress': return t('It is still busy with the last turn: wait, or interrupt it first.', '它还在忙上一轮：等它做完，或先打断它。');
    case 'send_in_progress': return t('The same message is still being delivered: try again in a moment.', '同一条消息还在投递中：稍等片刻再试。');
    case 'conversation_rollback_unsupported': return t('This agent does not support rolling back the conversation.', '这个 Agent 不支持回退对话。');
    case 'mode_fixed': return t('This agent fixes its mode when the session starts: start a new session to change it.', '这个 Agent 在会话开始时就固定了模式：要切换请新开会话。');
    case 'mode_above_project': return t('The selected mode exceeds the project\'s permission limit.', '所选模式超出了这个项目的权限上限。');
    case 'warmup_in_progress': return t('A prompt cache warmup is already running.', '已经在预热提示词缓存了。');
    case 'fork_in_place': return t('This session works directly in the project folder and cannot be forked.', '这个会话直接在项目目录里工作，不能分叉。');
    case 'fork_turn_not_completed': return t('Wait for a completed turn before forking this session.', '请等这一轮完成后再分叉这个会话。');
    case 'fork_snapshot_missing': return t('The snapshot for that turn is no longer in the repository.', '那一轮的快照已经不在仓库里了，没法从那里分叉。');
    case 'room_no_grant': return t('This agent\'s grant hasn\'t reached the machine yet: try again in a moment.', '这个 Agent 的授权还没到负责这个房间的机器：等一会儿再试。');
    case 'room_needs_name': return t('A room needs a name.', '房间要有个名字。');
    case 'room_members_count': return t('A room has too few or too many members.', '房间成员数量不符合要求。');
    case 'room_not_in_charter': return t('That member is not on this room\'s member list.', '这个成员不在这个房间的名单里。');
    case 'room_not_found': return t('The machine keeping this room no longer has it.', '负责这个房间的机器上找不到它了。');
    case 'room_read_only': return t('This conversation is read-only.', '这段对话是只读的，不能发消息或修改。');
    case 'room_message_not_found': return t('That message is no longer in this conversation.', '这条消息已经不在对话里了。');
    case 'room_nothing_to_resend': return t('Nobody this message failed to reach is in the conversation any more.', '这条消息没送到的成员已经不在对话里了，没法重发。');
    case 'room_message_delivered': return t('This message reached someone, so it stays: only one that reached nobody can be deleted.', '这条消息已经送到了人，留在对话里；只有谁都没送到的消息才能删除。');
    case 'room_message_not_owners': return t('Only your own message can be sent again.', '只有你自己发的消息能重发。');
    case 'nothing_to_say': return t('Nothing written yet.', '还没写内容。');
    case 'claude_no_project': return t('No project on this machine holds the folder it worked in.', '这台机器上没有项目包含它工作的文件夹。');
    case 'claude_folder_gone': return t('The folder it worked in is no longer on this machine.', '它工作的文件夹已经不在这台机器上了。');
    case 'claude_no_transcript': return t('Claude Code\'s record of this conversation isn\'t on this machine.', '这台机器上没有这段 Claude Code 对话的记录。');
    case 'no_default_project': return t('No workspace named, and this agent has no default workspace on this machine.', '没有指定工作区，这个 Agent 在这台机器上也没有默认工作区。');
    case 'login_no_url': return t('Sign-in has not printed its address yet: try again in a moment.', '登录流程还没输出链接：稍等片刻再试。');
    case 'login_bad_code': return t('That does not look like a valid sign-in code.', '这不是有效的登录码。');
    case 'login_no_code': return t('This sign-in finishes in the browser and takes no code.', '这个登录在浏览器里完成，不需要填登录码。');
    case 'login_not_waiting': return t('No sign-in is waiting for a code on this machine.', '这台机器上当前没有在等登录码的登录流程。');
    case 'login_agent_missing': return t('That agent is not installed on this machine: install it first.', '这台机器上还没有安装这个 Agent：请先安装。');
    case 'account_agent': return t('This coding agent does not support multiple accounts in Aide.', '这个编码 Agent 在 Aide 里不支持多账号。');
    case 'account_label': return t('An account name must be a single line of 1 to 64 characters.', '账号名称需要是 1 到 64 个字的单行文字。');
    case 'account_missing': return t('That account is no longer on this machine.', '这台机器上已经找不到这个账号了。');
    case 'account_login_waiting': return t('A sign-in for this account is already under way: finish or cancel it first.', '这个账号正在登录中：请先完成或取消它。');
    case 'account_in_use': return t('This account is currently in use: wait for it to finish, or stop it first.', '这个账号正在使用中：请等它结束或先停下来。');
    case 'account_active': return t('This is the active account: switch to another account first.', '这是当前正在使用的账号：请先切到别的账号。');
    default: return '';
  }
}

/** What a failure means, in the person's words (the other apps' humanError, 工单 #223 / #235). */
export function humanError(code: string, reason: string, message: string, forLogin: boolean = false): string {
  const byReason = reasonWords(reason);
  if (byReason !== '') return byReason;
  switch (code) {
    case 'permission_denied':
      if (message.indexOf('setup code') >= 0) return t('Wrong setup code.', '设置码不对。');
      if (forLogin) return t('Wrong account or password.', '账号或密码不对。');
      return t('Permission denied.', '没有权限执行这个操作。');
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

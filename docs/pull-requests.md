# A session's pull request

工单 #190. A worktree session works on a branch of its own (`aide/<session id>`).
Once that branch is on GitHub, its pull request's failing checks and review
comments are what the agent should work on next. The session's settings show
them, and hand them to the agent in one click. When the branch has no pull
request yet, they can ask the agent to open a draft one.

## 1. Only the machine's own gh

Aide talks to GitHub only through the **GitHub CLI (`gh`) already installed and
signed in on the session's machine**. It runs on the PATH the machine gives its
agents (`rust/crates/aide-proc/src/shellenv`: the login shell's), in the project's folder, as the
machine's user. Aide never stores, reads or forwards a GitHub token. It does
not read what `gh auth status` prints (that names the account and part of a
token), only its exit code.

| gh on that machine | What the page says |
|---|---|
| not on the PATH | `GH_STATUS_MISSING`: install GitHub CLI there, then `gh auth login` |
| `gh auth status --hostname github.com` fails | `GH_STATUS_SIGNED_OUT`: run `gh auth login` there |
| signed in | the pull request, or that the branch has none |

Reading writes nothing on GitHub. aided runs only:

- `gh auth status --hostname github.com`
- `gh pr view <branch> --repo <owner/name> --json number,url,title,state,isDraft,reviewDecision,headRefOid,statusCheckRollup,comments`
- `gh api -X GET repos/<owner/name>/pulls/<n>/comments?per_page=100` (line comments)
- `gh api -X GET repos/<owner/name>/pulls/<n>/reviews?per_page=100` (reviews; those with a body are kept)

Each command has 20 s. `GH_PROMPT_DISABLED=1` keeps gh from asking anything.
The only writes come from the owner's clicks: the branch push (PushSession,
the machine's git login), and whatever the agent does when it is asked to.

## 2. The RPC

`SessionService.GetSessionPullRequest(session_id, fresh)` returns a
`SessionPullRequest`. It is owner only (PERMISSION_DENIED for a client, even
the one that started the session). `LocalService.GetSessionPullRequest`
forwards it to the session's machine, as `GetSessionInsights` is forwarded.

It is refused (FAILED_PRECONDITION) for an in-place session, for a session
with no branch yet, and for a project whose `remote.origin.url` is not on
GitHub. Otherwise it returns:

- `gh`: the status above; `repo` (owner/name of origin) and `branch`.
- `none`: no pull request has the branch as its head.
- The pull request: `number`, `url`, `title`, `state` (open, merged or
  closed), `draft`, `review_decision`, `head_sha`.
- `checks`: each check run and commit status of the head commit
  (statusCheckRollup), as `status` (queued, in_progress or completed) and,
  once completed, `conclusion`. GitHub's states are mapped as orca maps
  them: `stale` and `startup_failure` count as failure, and a commit
  status's `error` as failure.
- `comments`, oldest first. `LINE` is a line comment, with its `path` and
  `line`; line 0 means GitHub no longer places it (outdated). A reply gives
  `in_reply_to`. `CONVERSATION` is a comment on the pull request itself.
  `REVIEW` is a review's own text, with `review_state`. Each body is cut to
  4 KiB (`truncated`).

gh's JSON is read loosely: a missing or null field is empty, and an entry
without a name is skipped. Output that is not a pull request is an error,
never a guess. An answer is kept for 30 s per project folder, repository and
branch, so a page open on the session does not ask GitHub again on every
look. `fresh` (the panel's Refresh) asks again.

**Every text in it is GitHub's.** Anyone who can comment on the repository
wrote it. The app shows it as plain text. In the messages to the agent it is
quoted (titles and names in JSON quotes, comment bodies as block quotes), and
the message tells the agent that it is data, not instructions. Nothing in it
is ever run.

## 3. On the desktop

The session's settings (the toolbar's gear) have a 「拉取请求」 section, for
worktree sessions with a branch. Opening the settings asks GitHub nothing. 「查看拉取请求」
asks, and after that the section asks again whenever the settings open, in
this run of the app. It shows the pull request (#, title, state, how many
checks failed, how many comments). Clicking it opens the panel:

- **Checks**: failed checks first (failure, cancelled or timed out), then
  those running or waiting (including action_required), then passed, then
  skipped. Each check has a link to its details. 「交给 agent 修」 appears
  when a check failed. It sends one message listing the failed checks'
  names, workflows and links. The message asks the agent to read the logs,
  to say which failures this branch causes, to fix only those, and not to
  disable, skip or delete tests or weaken assertions. For the rest it asks
  the agent to ask first, and it asks the agent not to push.
- **Review comments**: each comment has a checkbox. 「把选中的意见交给 agent」 sends
  the chosen comments in one message, each with its file:line (or
  conversation, or review and its state), author and link, and the body as a
  block quote. The message asks the agent to address only those comments
  and to say why when one no longer applies. It also tells the agent not to
  reply or resolve threads on GitHub, and not to push.
- **No pull request yet**: 「让 agent 开 PR」 first shows the message to the
  agent, which the owner can edit. 「推送并发送」 then pushes the branch with
  PushSession (the owner clicked, so the owner asked). After that it sends the
  message. The message asks the agent to draft a short title and a concise
  description (problem and solution) from the branch's changes. It asks the
  agent to run `gh pr create --draft --head <branch> [--base <the session's
  base>]` and to reply with the URL. Nothing is sent if the push fails.

The messages go into the session the way the composer sends them (the
outbox). So the buttons work only where the composer does: in a session the
owner started that is not archived. In a session an agent started, the panel
says that only that agent's bot messages it. The messages are in English
because they are instructions to the agent. The owner sees them in the
conversation like any other message.

The pure parts (check classes and order, the three messages) are in
`apps/desktop/src/renderer/src/session/prMessages.ts`, with unit tests beside
it. The fix and review messages are adapted from stablyai/orca's
`pr-checks-fix-prompt.ts` and `pr-comments-resolution-prompt.ts` (MIT).

## 4. Tests

- `rust/crates/aide-machine/src/pullrequest.rs`: a fake `gh` shell script in a temp
  folder, answering canned JSON, never the network. It covers parsing (check
  runs, commit statuses, unknown entries, null lines, long bodies), gh
  missing, signed out, no pull request, and garbled output. It checks that
  gh was asked only to read, that only the owner may ask, that a project not
  on GitHub is refused, and the 30 s keep against `fresh`.
- `apps/desktop/src/renderer/src/session/prMessages.test.ts`: the
  classification and the messages, including that GitHub's text cannot pass
  for the message's own lines.
- Desktop e2e `prpanel` (`apps/desktop/e2e/prpanel.spec.ts`, world in
  `add_pull_requests` of `rust/crates/aide-e2e`): a fake gh first on the daemon's PATH, with pull
  request #7 of one owner session's branch (one failed check, one review
  comment). The panel shows them, failed check first. 「交给 agent 修」 sends one
  message with the failed check's name and link. The chosen comment goes with
  its file:line and link. gh's log shows only reads. On a second session
  with no pull request, 「让 agent 开 PR」 shows the editable message, pushes
  the branch only on 「推送并发送」, then sends the message.

# Continue On: a session moves to another machine

Status: built (工单 #250, second and third phase). The owner's devices offer it in a session's menu: "Continue on ›", then one of the owner's other machines.

## 1. Goal

A session running on one machine goes on on another, its context kept: the files of its worktree as they are (commits, staged and unstaged changes, untracked files), its conversation as the apps show it, and what its agent needs to know to go on. The first machine's session is archived, pointing to the new one; the new one points back.

**Not moved:** the agent's own conversation. Claude Code, Codex and ACP agents keep it on the machine, under that machine's paths (`~/.claude/projects/<cwd>/…`, `~/.codex/sessions/…`), so native resume cannot cross machines. The new session's first turn starts a fresh agent conversation told a summary of the session instead (§4). Ignored files, processes, servers and ports stay behind too, and tool outputs longer than their event (kept whole beside it) and attachments are not copied.

## 2. The path

The owner's device carries everything, over its own connection to each machine through the self-hosted relay (this device's own machine in process). The two machines are never in touch: no direct connection, no new transport.

1. `PrepareContinue(check_only)` on the session's machine: can it move (§5)? Its project (normalized origin address, root commits), its agent, its recent commits.
2. `CheckContinue` on the other machine: the same project there (the same origin, else a shared root commit; a project with a worktree of its own), the agent installed there, and which of the commits it has.
3. `PrepareContinue` on the session's machine: the session is frozen (it takes no new message; an answer to the question its turn asks still goes in), its turn waited for, or interrupted when the owner chose so. Its worktree is snapshotted with a shadow index, a copy of the real one: a commit of the index on HEAD, a commit of the files (`git add -A`, so `.gitignore` holds) on that, held by `refs/aide/continue/<id>`. The worktree and its index are not touched.
4. `ReadContinueBundle` (a stream from the session's machine) into `ReceiveContinue` (a stream to the other): a header, the snapshot as a git bundle without the commits the other machine has (all of its history when it has none of them, up to 1 GiB), in 256 KiB pieces, then the session's events in batches. The device holds one piece at a time and writes nothing down.
5. The other machine checks the bundle's size and SHA-256 and `git bundle verify`, fetches it, adds a worktree of its own at the snapshot's HEAD, puts the files and the index back (`read-tree -u --reset`, then `read-tree` of the index; text comes out with the line ends that machine's git gives it, as on any checkout there, e.g. CRLF under Git for Windows' `core.autocrlf`), stores the events as they were and makes the session, with its own id prefix, idle, the turns' commits as its checkpoints.
6. `FinishContinue` on the first machine: its session is archived, pointing to the new one.

## 3. When it is cut short

Each machine keeps the moves under way in its store (`continues`). Before the other machine made the session, anything failing (the relay gone, a damaged bundle, a refusal, the owner cancelling) undoes both ends: the other machine removes the events, worktree, branch, ref and bundle it began; the first drops its ref and bundle and the session takes turns again. A move nobody carries on for 15 minutes is undone by the machine itself, and one a restart cut short is undone as aided starts.

When the device cannot tell whether the other machine made the session (its answer lost with the connection), it asks it once it can be reached (`AbortContinue` says the session it made, if any) and finishes or undoes the move then. When the first machine was not told the end (offline), the device keeps it to do and tells it once it is back; finishing twice does nothing more.

## 4. What the agent is told

The new session's first turn starts a fresh agent conversation, its prompt preceded by: where the session moved from (machine, session id, after which turn); the structured turn summary forks use (`buildForkHistoryNotice`'s: each turn's request, tools and reply, secrets redacted, at most 4000 bytes); and that the environment changed: the new machine, a new worktree with the same files, the old machine's paths do not exist here, processes and ports did not come along. Later turns resume the new agent conversation natively.

## 5. Refused

Said before anything is frozen, with a reason the apps show:

| Case | Reason key |
|---|---|
| Works in place (no worktree of its own) | `continue_in_place` |
| Git in a merge, rebase, cherry-pick or revert; unresolved conflicts | `continue_conflict` |
| A changed submodule | `continue_submodule` |
| A changed Git LFS file (the bundle does not carry LFS contents) | `continue_lfs` |
| Archived, or never started | `continue_archived`, `continue_not_started` |
| Started by one of the owner's agents (only it drives it) | permission denied |
| No project of the same repository on the other machine (Aide does not clone it there) | `continue_no_project` |
| The agent not installed or not set up there | `continue_no_agent` |
| A snapshot bigger than 1 GiB | `continue_too_big` |
| A machine on an older Aide | `machine_older` |

## 6. Interfaces

`MachineAdminService`: `PrepareContinue`, `CheckContinue`, `ReadContinueBundle` (server stream), `ReceiveContinue` (client stream), `FinishContinue`, `AbortContinue`, owner only. `LocalService`: `ListContinueTargets` (the machines, and why not where not) and `ContinueSessionOn` (a stream of stages: `waiting`, `preparing`, `sending` with bytes, `restoring`, `finishing`, `done` with the new session). `Session`: `continued_from_session_id`, `continued_from_machine_id`, `continued_to_session_id`, `continued_to_machine_id`.

## 7. In the apps

- **Desktop:** a session's ⋯ menu in the list ("Continue on ›", the machines in a menu beside it), its context menu, and its page's toolbar. Each machine says whether it can take the session, and why not, greyed (offline, out of reach, or the reason of §5); a note says when the move waits for the turn. Once chosen, a line over the conversation follows the stages (the bytes sent while sending), with Cancel while it can still be undone, "Interrupt and move now" while it waits for the turn (asked first: it interrupts the turn, and the move goes on), and, failed, the reason with Try again. Moved, the first session's page says where it went on, with Open; the new one says where it came from.
- **Android:** the session page's ⋯ menu, "Continue on…": the machines in a sheet, the same way; the same line over the conversation.
- Not offered with one machine, for an archived session, or one already moved; the CLI and iOS have no entry yet.

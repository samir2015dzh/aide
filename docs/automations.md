# Automations (定时任务)

An automation is a prompt a machine starts as a new session of the owner's
on a schedule (工单 #189): every hour, every day, every weekday (Monday to
Friday) or once a week, at a time of the **machine's own local time zone**.
It is the owner's alone: made, changed, run and deleted only by the owner
(in the app, or with `aide automation` through the app on their computer),
and its sessions are the owner's, as if the owner had started them there.

The idea comes from Orca's Automations (stablyai/orca); no code of it is
used.

## 1. What an automation is

- **Where it works**: a project on one machine, and a coding agent the
  project allows. Its sessions work in the project's own workspace (a
  worktree per session, or in place, as the project is set up), with the
  model, effort and mode the automation gives, else the machine's defaults
  for the agent (and a DSH project's permission preset), else the agent's
  own: exactly as a session the owner starts with nothing chosen. The
  app's sheet keeps an automation's model, effort and mode only while its
  agent stays the same; another agent gets the machine's defaults.
- **What it asks**: its prompt, the first message of each session. `#s_…`
  references and `!plan`/`!implement` work in it as in any prompt.
- **When**: `hourly` at a minute; `daily`, `weekdays` or `weekly` at
  `HH:MM`; `weekly` on a weekday (0 Sunday to 6 Saturday). The machine's
  time zone is the one the computer is in now: changed while aided runs
  (its `TZ`, or what `/etc/localtime` links to), the scheduler and the list
  follow it at once.
- **Its name**: each session it starts is titled `定时：<name>`, so the
  session list says where it came from; its `created_by` is `owner`.
- **On or off**: a new automation is **made turned off**, whatever was
  asked, so that the owner tries it first ("试跑一次" / `aide automation
  run`) and then turns it on.

The machine keeps them in its store (`automations`, an
`aide.machine.v1.ListAutomationsResponse`), with each one's last run and
its next one; they survive restarts and updates.

Each one's **run history** (工单 #275) is kept beside them
(`automation_runs/<id>`, an `aide.machine.v1.ListAutomationRunsResponse`,
newest first): one row per run, whatever became of it, with when it was
due (`scheduled_for`; unset for a run now), when it ran (`at`), its
session and outcome (`started`, `failed`, `missed`, `skipped`,
`deferred`), why where it did not start, and, once the turn its session
ran ends, when (`ended_at`) and how (`failure`: unset for a turn that
finished, `FAILURE_KIND_INTERRUPTED` for one someone stopped, else why it
failed). A missed row says how many times the automation was due while
it could not run (`missed_count`): one row for all of them. The history
keeps the last 90 days, at most 200 runs, whichever is fewer; older rows
go as new ones come. Deleting the automation deletes its history; the
sessions stay. Before #275 the machine kept only the last run
(`last_run`) and the last session that started (`last_session_id`).

## 2. When it runs

aided's scheduler (`rust/crates/aide-machine/src/automations.rs`) wakes at each minute
and when an automation changes. For each automation turned on:

- **Its next run** is the first time after now that its schedule names on
  the machine's clock. Turning it on, or changing its schedule, plans it
  afresh from now. Clocks going forward or back are kept as a person would
  expect: a daily time that falls in an hour the clocks skip runs once
  that day, as late as the skip is long (02:30 → 03:30); one that falls in
  an hour they repeat runs once; an hourly one runs every real hour, so
  twice in a repeated hour and not in a skipped one.
- **Due now** (up to 2 minutes late): it starts the session as the owner,
  records the run (`started`, with the session) and plans the next. One
  deleted, turned off or rescheduled between being found due and its
  session's start starts none.
- **Due long ago** (aided was not running, or the computer slept): it is
  **not caught up**. The run is recorded once as `missed`, at the time it
  was due, with how many were missed (`missed_count`), and the next is
  planned from now. An automation set to `defer_when_offline` (工单 #265)
  runs once instead, recorded `deferred` with when it was due.
- **A start that fails** (the project is gone, the agent unavailable or
  paused, the machine paused…) records `failed` with why; it is not tried
  again before its next run.
- **One run at a time**: due while the session of its last run is still at
  work (queued, preparing, running or waiting for an answer), the run is
  `skipped`, saying so, and the next is planned. Running it now is refused
  then (FAILED_PRECONDITION). Due while "run now" is starting its session,
  the run waits for that start and is then judged (skipped, for that
  session, as it is at work).

"Run now" (`RunAutomation`, "试跑一次", `aide automation run`) works whether
the automation is on or off, records a `manual` run, and changes no plan.
A start it makes that fails is recorded `failed` and refused with the code
the start gave (UNAVAILABLE, NOT_FOUND, FAILED_PRECONDITION, …).

A run is planned (its next run kept) before its session starts: should
aided stop in between, that run is neither started nor recorded missed.

Every change and every run is in the machine's audit log:
`automation.create|update|delete` and `automation.run` (decision `allow`
with the session, `fail` with why, `skip` or `missed`), subject `owner`;
the session itself is also logged as `session.start`, as any.

## 3. Interfaces

- **Machine** (`aide.machine.v1.MachineAdminService`, owner only):
  `ListAutomations` (with the machine's `time_zone`, an IANA name where it
  has one, and its UTC offset now), `SaveAutomation` (no id: create; the
  project must be on the machine and allow the agent, the prompt must not be
  empty, the schedule's fields in range; and what every run's start would
  refuse is refused now, by the same checks: a model, effort or mode the
  agent does not offer here, an unknown macro, a session reference that
  does not hold. What may change by its run is not: an agent unavailable
  or paused now is not checked, nor an ACP agent's modes and efforts before
  a session of it ran here), `DeleteAutomation` (the sessions it started
  stay), `RunAutomation` and `ListAutomationRuns` (its run history, each
  row saying whether its session is still on the machine: `session_gone`).
- **Owner's devices** (`aide.local.v1.LocalService`): the same five; the
  list goes over every machine that can be reached (`zones` gives each one's
  time zone, `unreachable` those that can't be), the others to the machine
  named. A Mac that is only a machine has its own.
- **App**: Settings › 定时任务 lists them all with where each works, its
  agent, its schedule in words on its machine's clock (「每个工作日
  09:00」, with the zone, or that it is not known), a switch, its last run
  (its session opens from there) and its next, on its machine's clock. A sheet makes and changes one (made turned off, it
  says so); 试跑一次 runs one; deleting asks first. 运行记录 opens its run
  history: each run's planned and actual time, its outcome in a word
  (成功, 失败, 已中断, 运行中, 错过 ×n, 跳过, 顺延), why, and its session,
  which opens from the row; a deleted session's row is grey and says so.
- **CLI**: `aide automation list|create|update|delete|run|runs|enable|disable`
  ([cli.md](cli.md)), through the Aide app on the computer it runs on.
  Its times (last and next run) are on the machine's clock, as the
  schedule is, with the zone's abbreviation. `update --schedule weekly`
  without `--day` keeps the day of one already weekly.

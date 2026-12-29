//! The command tree as Go's cobra has it (internal/cli), word for word:
//! every command with its help and flags. tests/tools.rs checks the tools
//! among them against the Go CLI's, tests/help.rs the help and the errors.

use crate::cobra::{Args, Flag, Kind};

/// What a command does when it is run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Runs {
    /// Its work.
    Work,
    /// Prints its help: a group of subcommands, any other word a usage
    /// error.
    Help,
    /// Nothing: only a parent.
    Not,
}

pub(crate) struct CmdDef {
    pub path: &'static [&'static str],
    /// The arguments, as its usage names them ("<session id>").
    pub takes: &'static str,
    pub args: Args,
    pub runs: Runs,
    pub hidden: bool,
    pub short: &'static str,
    pub long: &'static str,
    /// Sorted by name, as pflag visits them.
    pub flags: &'static [Flag],
}

const COMMAND: CmdDef =
    CmdDef { path: &[], takes: "", args: Args::Any, runs: Runs::Work, hidden: false, short: "", long: "", flags: &[] };

/// The root's own help line.
pub(crate) const ABOUT: &str = "Drive Claude Code, Codex and other coding agents on your owner's machines through Aide";

/// The root's persistent flags, inherited by every command; the output's
/// default is the caller's.
pub(crate) static PERSISTENT: &[Flag] = &[
    Flag::of("as", Kind::Str, "", "who you are under this agent, when several bots or chats share it: your own name (or your conversation's key); replies and news come back to that name. Default: $AIDE_AS, which `message hook` sets in Claude Code"),
    Flag::of("lang", Kind::Str, "", "the language of what a person reads: zh-CN, en or auto (default: $AIDE_LANG, else the system's); -o json is the same in any"),
    Flag::of("output", Kind::Str, "text", "output format: text (to read) or json (one document, see docs/cli-output.md); AIDE_OUTPUT=json makes json the default").short('o'),
];

/// In the order Go adds them, which an unknown word's suggestions keep.
pub(crate) static COMMANDS: &[CmdDef] = &[
    CmdDef {
        path: &["auth"],
        args: Args::None,
        runs: Runs::Help,
        short: "Log this agent in to the owner's server, check the login, or forget it",
        ..COMMAND
    },
    CmdDef {
        path: &["auth", "login"],
        takes: "[server]",
        args: Args::Max(1),
        short: "Log in to the owner's server with the account and password",
        long: "Log in to the owner's server with their account and password
(docs/accounts.md): the server signs this agent in itself; no one approves,
nothing to compare.

The server is the argument (relay.example.com), else $AIDE_SERVER; there
is no default. The account is --account, else $AIDE_ACCOUNT, else asked
for; pass the password via $AIDE_PASSWORD or --password-stdin (or enter it
interactively on a terminal) so it never lands in command arguments or shell
history, and clear $AIDE_PASSWORD right after login. In a managed
environment where passwords stay in a vault and the agent cannot read a
plaintext password, connect over MCP instead using browser OAuth 2.1 + PKCE
against the relay's MCP URL (https://<relay>/mcp/<key>, from Settings ›
Connect › Assistants or `aide-relay mcp-url`): the owner signs in
directly in the browser and the password never passes through the agent.
The agent may use every machine, project and coding agent until it is
revoked, and is signed out when the owner changes the password.

Already logged in to this server, it checks with it and does nothing while
the owner still admits this agent; once the owner revoked it, it logs in
again as a new agent. To log in to another owner, run `aide auth logout`
first, unless the old owner is gone from its server (it erased
everything): then login goes to the new one directly.

On a computer where the Aide app is logged in, there is nothing to type:
with no server given (no argument, no $AIDE_SERVER, no --account), or with
--from-app, this agent logs in through the app, which has the server sign
its grant; no account or password is asked. It is an agent of its own all
the same, with its own key, listed and revoked in the app like any other.",
        flags: &[
            Flag::of("account", Kind::Str, "", "the owner's account (default: $AIDE_ACCOUNT, else asked for)"),
            Flag::of("from-app", Kind::Bool, "false", "log in through the Aide app logged in on this computer: no account or password"),
            Flag::of("name", Kind::Str, "", "name shown to the owner (default: the current name when logging in again, else client@<hostname>; at most 64 bytes)"),
            Flag::of("password-stdin", Kind::Bool, "false", "read the password from stdin"),
            Flag::of("yes", Kind::Bool, "false", "").deprecated("it did nothing on a server of one's own"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["auth", "logout"],
        args: Args::None,
        short: "Log this client out: the Aide app on this computer revokes it, and its key and grant here are forgotten",
        long: "Log this client out. When the Aide app on this computer is logged in to
the same owner, it revokes the client's grant first (logging out ends the
agent, as the app's own log-out button does); otherwise the owner revokes it
in the Aide app. Either way the key and grant on this computer are
forgotten. The app's own login is not touched.",
        ..COMMAND
    },
    CmdDef {
        path: &["auth", "status"],
        args: Args::None,
        short: "Check this client's login: identity, grant, and the server connection",
        long: "Check this client's pairing, step by step: the identity stored on this
computer, the owner's grant, the relay connection, and whether the grant is
the owner's latest. Each failing step says what to do. Exit code 0 when the
agent can work (warnings included), 3 when it is not paired, revoked or its
grant expired, 4 when the relay is unreachable.",
        ..COMMAND
    },
    CmdDef {
        path: &["login"],
        takes: "[server]",
        args: Args::Max(1),
        hidden: true,
        short: "Log in to the owner's server with the account and password",
        long: "Log in to the owner's server with their account and password
(docs/accounts.md): the server signs this agent in itself; no one approves,
nothing to compare.

The server is the argument (relay.example.com), else $AIDE_SERVER; there
is no default. The account is --account, else $AIDE_ACCOUNT, else asked
for; pass the password via $AIDE_PASSWORD or --password-stdin (or enter it
interactively on a terminal) so it never lands in command arguments or shell
history, and clear $AIDE_PASSWORD right after login. In a managed
environment where passwords stay in a vault and the agent cannot read a
plaintext password, connect over MCP instead using browser OAuth 2.1 + PKCE
against the relay's MCP URL (https://<relay>/mcp/<key>, from Settings ›
Connect › Assistants or `aide-relay mcp-url`): the owner signs in
directly in the browser and the password never passes through the agent.
The agent may use every machine, project and coding agent until it is
revoked, and is signed out when the owner changes the password.

Already logged in to this server, it checks with it and does nothing while
the owner still admits this agent; once the owner revoked it, it logs in
again as a new agent. To log in to another owner, run `aide auth logout`
first, unless the old owner is gone from its server (it erased
everything): then login goes to the new one directly.

On a computer where the Aide app is logged in, there is nothing to type:
with no server given (no argument, no $AIDE_SERVER, no --account), or with
--from-app, this agent logs in through the app, which has the server sign
its grant; no account or password is asked. It is an agent of its own all
the same, with its own key, listed and revoked in the app like any other.",
        flags: &[
            Flag::of("account", Kind::Str, "", "the owner's account (default: $AIDE_ACCOUNT, else asked for)"),
            Flag::of("from-app", Kind::Bool, "false", "log in through the Aide app logged in on this computer: no account or password"),
            Flag::of("name", Kind::Str, "", "name shown to the owner (default: the current name when logging in again, else client@<hostname>; at most 64 bytes)"),
            Flag::of("password-stdin", Kind::Bool, "false", "read the password from stdin"),
            Flag::of("yes", Kind::Bool, "false", "").deprecated("it did nothing on a server of one's own"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["agent"],
        runs: Runs::Not,
        short: "The coding agents this client may run, and setting one up on this machine",
        ..COMMAND
    },
    CmdDef {
        path: &["agent", "list"],
        args: Args::None,
        short: "List the coding agents this client may run on each machine, with the models and reasoning efforts they offer",
        long: "List the coding agents this client may run: installed and logged in on
the machine, and in the grant. Each shows the models it offers there, with
the reasoning efforts each model takes, and the model and effort a session
runs with when session start names none (the owner's default for the agent
on that machine, else the agent's own; empty when Aide can't tell).
Pass a model's id to session start --model and one of its efforts to
--effort. An ACP agent (deepseek, gemini, ...) also lists its session modes
(permission presets) for --mode; it tells its models, efforts and modes
only in a session, so they show once one of its sessions has started on
that machine. Deepseek's modes are DeepSeek Harness's permission presets
(read-only, workspace-write, danger-full-access, ...), listed before any
session.

Antigravity reports scoped model_catalogs instead of a machine-wide model
list. Each snapshot includes scope, source, state, observation/expiry times,
and stale. A catalog's default_model is the initial selection in that scope;
current_model may change. An unknown or session_required catalog is not an
empty entitlement list. Only state=known confirms the reported choices
(including an empty list); expired snapshots are historical. The session's
own config options remain authoritative. Listing never creates a session
or sends a prompt. It queries session/options only when advertised.

A machine that is offline is listed after the agents as machine/*: its
agents cannot be listed until it is back. Being offline is not an error.",
        flags: &[
            Flag::of("agent", Kind::Str, "", "only this agent (e.g. codex)"),
            Flag::of("machine", Kind::Str, "", "only this machine (name or id)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["agent", "login"],
        takes: "antigravity",
        args: Args::Exact(1),
        short: "Sign in to the official Antigravity ACP server on this machine",
        flags: &[
            Flag::of("method", Kind::Str, "oauth-personal", "ACP authentication method (oauth-personal, oauth-business, gemini-api-key, agent-platform)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["usage"],
        args: Args::None,
        short: "Show Claude plan usage (5-hour and weekly windows) on each machine, for pacing work",
        long: "Show how full the Claude plan's rate-limit windows are on each machine —
the five-hour window and the weekly limits, each as a percent used and when
it resets — so the scheduler can hold work before it hits a cap.

The reading is taken on the machine from the signed-in account's token
(Claude Desktop, or the Claude Code credentials file); the token never
leaves the machine, and nothing here carries it, only the windows. When
there is no reading the usage shows as unavailable with the reason
(signed_out, no_token, api_error, parse_error, unsupported). A reading kept after a
failed refresh is marked stale.",
        flags: &[
            Flag::of("machine", Kind::Str, "", "only this machine (name or id)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["project"],
        args: Args::None,
        runs: Runs::Help,
        short: "The projects this client can work in, addressed as machine/project",
        ..COMMAND
    },
    CmdDef {
        path: &["project", "list"],
        args: Args::None,
        short: "List the projects this client can work in, as machine/project, with the coding agents it may run there",
        long: "List the projects this client can work in. Each is addressed as
machine/project (e.g. vps-1/demo); pass that to session start --project.
A project name that only one machine has can be given alone.

Each project shows what it is (the owner's description), how sessions work
there (a worktree per session from a base branch, or in place in the
directory), the sessions with a turn in progress there, the machine's
platform, the coding agents this agent may run, and whether a session can
start now: ready, paused (by the owner), full (the machine runs as many
sessions as it takes), or no_agent.

A machine that is offline is listed after the projects as machine/* with
when it was last seen: its projects cannot be listed until it is back.
Being offline is not an error: the exit code is 0 even when every machine
is offline.",
        flags: &[
            Flag::of("machine", Kind::Str, "", "only this machine (name or id)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session"],
        args: Args::None,
        runs: Runs::Help,
        short: "Start and manage coding-agent sessions",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "answer"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Answer the question the agent asked (it waits for it)",
        long: "Answer the agent's pending question: pick options with --choose (label or
number, repeatable for multi-select), give free text with --text, or answer
each item of a multi-part question with --item <header or id>=<value>.
--decline tells the agent nobody will answer, so it goes on on its own.
A message sent with `aide session send` while the agent waits also answers it.",
        flags: &[
            Flag::of("choose", Kind::Array, "", "option to pick, by label or number (repeatable)").short('c'),
            Flag::of("decline", Kind::Bool, "false", "no answer: the agent goes on on its own"),
            Flag::of("item", Kind::Array, "", "answer one item of a multi-part question: <header or id>=<option or text> (repeatable)"),
            Flag::of("question", Kind::Str, "", "question id (default: the pending one)"),
            Flag::of("text", Kind::Str, "", "free-text answer"),
            Flag::of("timeout", Kind::Dur, "0s", "with --wait: stop waiting after this long (exit code 6; the turn goes on, see session get). Pass one below the time limit of the tool running this command"),
            Flag::of("wait", Kind::Bool, "false", "block until the turn finishes, then print the session with the agent's full result (exit code: how the turn went); without it the command returns at once and session get shows progress and, once idle, the result"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "archive"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Archive a session you are done with: it becomes read-only and its worktree is freed (its branch keeps the work)",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "diff"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Show the session's changes (cumulative, or one --turn; worktree projects only)",
        flags: &[
            Flag::of("stat", Kind::Bool, "false", "summary only"),
            Flag::of("turn", Kind::U32, "0", "only this turn's changes"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "events"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Show a session's events (messages, tool calls, turns, questions), a page at a time: the latest by default",
        long: "Show a session's events, oldest first, a page at a time. Each event has a
seq; without a cursor the page is the latest --limit events.

  --after SEQ   the events right after SEQ: what happened since you last
                looked (pass the last seq you saw, or the session's
                last_event_seq from session get)
  --before SEQ  the events right before SEQ: older ones

The JSON page object has first_seq and last_seq (cursors for --before and
--after) and has_more_before / has_more_after. With --after and nothing
new, events is empty and last_seq is still SEQ.

A DSH native session's (dsh_…) are its conversation as DeepSeek Harness saved it.",
        flags: &[
            Flag::of("after", Kind::U64, "0", "the events right after this seq"),
            Flag::of("before", Kind::U64, "0", "the events right before this seq"),
            Flag::of("limit", Kind::U32, "50", "events per page (at most 1000)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "fork"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Start a new session from where turn N of a worktree session left it, with a new first message; the session forked from is not changed",
        flags: &[
            Flag::of("idempotency-key", Kind::Str, "", "retrying with the same key returns the same session"),
            Flag::of("message", Kind::Str, "", "the new session's first message"),
            Flag::of("message-file", Kind::Str, "", "read the message from a file (- for stdin)"),
            Flag::of("title", Kind::Str, "", "a short title for session lists (default: the first line of the message)"),
            Flag::of("turn", Kind::U32, "0", "the turn whose work the new session starts with, with the turns before it (0: the session's base)").required(),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "get"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Show a session: its status and progress; its question when it asks one; the agent's full result once a turn is over",
        long: "Show a session: its status and progress; its question when it asks one; the agent's full result once a turn is over.

A DSH native session (dsh_…, from session list --native) shows as DeepSeek Harness keeps it: its title,
state, folder and last activity, read-only.",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "insights"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Review a session: each turn's time, failures and retries, questions, tool calls, changes and tokens, and a better prompt for such work (Markdown)",
        long: "Review a session from its events, as its machine works it out by rules (no model is
asked): each turn's time, failures and retries, stalls and interrupts, the
agent's questions and how long they waited, tool calls by kind, changes and
tokens; what the review finds, and a better prompt to dispatch such work
with. The text is Markdown to paste into a delivery record. The machine
keeps the review from the session's archive, or from the last time it was
asked, until a new event comes.",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "interrupt"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Stop the turn in progress; the session stays, and the next message goes on in the same conversation",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "list"],
        args: Args::None,
        short: "List this client's sessions on all reachable machines (not the archived ones unless --archived)",
        long: "List this client's sessions on all reachable machines (not the archived ones unless --archived),
and those of others when the grant lets it see sessions it did not start.

--native also lists the DeepSeek Harness sessions Aide did not start (the owner's own in DSH
Desktop, another tool's), as DSH keeps them on each machine: read-only, with ids dsh_…, for
session get and session events. They are listed only to a grant that sees sessions it did not
start, in the projects it covers. Their state is running, idle, ended or unknown; --status
running or idle, --archived and --since (by last activity) apply to them too.",
        flags: &[
            Flag::of("archived", Kind::Bool, "false", "list the archived sessions instead"),
            Flag::of("machine", Kind::Str, "", "machine name or id"),
            Flag::of("native", Kind::Bool, "false", "also list the DeepSeek Harness sessions Aide did not start (read-only, ids dsh_…)"),
            Flag::of("since", Kind::Dur, "0s", "only sessions updated within this duration"),
            Flag::of("status", Kind::Str, "", "filter by status (queued, running, waiting_input, idle, crashed, archived)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "push"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Push a session's branch to its repository's remote, with the machine's own git login (worktree sessions only; Aide never pushes unasked)",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "rollback"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Put an idle worktree session back to where turn N left it, discarding the later turns' conversation and changes",
        flags: &[
            Flag::of("turn", Kind::U32, "0", "the turn to keep, with the turns before it (0: roll every turn back)").required(),
            Flag::of("yes", Kind::Bool, "false", "roll back without asking: the later turns are discarded"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "send"],
        takes: "<session id>",
        args: Args::Exact(1),
        hidden: true,
        short: "Send a message to a session; while it works, the message joins the running turn",
        long: "Send a message to a session.

Attach files with -f (repeatable). An idle session starts a new turn. While a turn runs, Claude Code and Codex
take the message into that turn (at the next tool boundary); agents that
take input only between turns (ACP) run it as the next turn, right after.
--wait returns once the agent has handled every message sent so far.",
        flags: &[
            Flag::of("file", Kind::Array, "", "attach a file (repeatable)").short('f'),
            Flag::of("message", Kind::Str, "", "message text"),
            Flag::of("message-file", Kind::Str, "", "read the message from a file (- for stdin)"),
            Flag::of("timeout", Kind::Dur, "0s", "with --wait: stop waiting after this long (exit code 6; the turn goes on, see session get). Pass one below the time limit of the tool running this command"),
            Flag::of("wait", Kind::Bool, "false", "block until the turn finishes, then print the session with the agent's full result (exit code: how the turn went); without it the command returns at once and session get shows progress and, once idle, the result"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "start"],
        short: "Start a coding-agent session (Claude Code, Codex, Gemini, Cursor, ...) in a project, or in a GitHub repository",
        flags: &[
            Flag::of("agent", Kind::Str, "claude", "coding agent to run: claude, codex, or an ACP agent (gemini, cursor, copilot, ...); aide project list shows those available"),
            Flag::of("base", Kind::Str, "", "base git ref of the session's worktree (worktree projects only; default: the project's); fetched from the project's remote when the machine lacks it"),
            Flag::of("branch", Kind::Str, "", "with --repo: the branch the session's worktree starts from (default: the repository's default branch)"),
            Flag::of("effort", Kind::Str, "", "reasoning effort, one aide agent list shows for the model (default: the one the owner set for the agent on that machine, else the agent's own)"),
            Flag::of("expect", Kind::Array, "", "a file the session should leave in its workspace, relative to it (repeatable): checked at each turn's end, and the check is in session get and in the turn's receipt (only whether it exists)"),
            Flag::of("expect-pr", Kind::Bool, "false", "the session should leave a pull request of its branch (worktree sessions): a turn that ends without one is marked unfinished, and its receipt says so"),
            Flag::of("file", Kind::Array, "", "attach a file (repeatable; images are shown to the agent, other files are saved on the machine and listed by path)").short('f'),
            Flag::of("idempotency-key", Kind::Str, "", "retrying with the same key returns the same session"),
            Flag::of("machine", Kind::Str, "", "with --repo: the machine to work on (name or id; default: the only one online)"),
            Flag::of("mode", Kind::Str, "", "session mode (an ACP agent's permission preset), one aide agent list shows for the agent (default: the one the owner set for the agent on that machine, else the agent's own)"),
            Flag::of("model", Kind::Str, "", "model to run, one aide agent list shows for the agent (default: the one the owner set for the agent on that machine, else the agent's own)"),
            Flag::of("project", Kind::Str, "", "where to work: machine/project as aide project list shows it, or the project alone when only one machine has it"),
            Flag::of("prompt", Kind::Str, "", "prompt text"),
            Flag::of("prompt-file", Kind::Str, "", "read the prompt from a file (- for stdin)"),
            Flag::of("question-timeout", Kind::Dur, "30m0s", "how long the agent's questions wait for an answer before it goes on alone (0: nobody will answer)"),
            Flag::of("repo", Kind::Str, "", "instead of --project: a GitHub repository to work in (owner/repo or its URL), which the machine clones, or fetches again, with its own git login"),
            Flag::of("timeout", Kind::Dur, "0s", "with --wait: stop waiting after this long (exit code 6; the turn goes on, see session get). Pass one below the time limit of the tool running this command"),
            Flag::of("title", Kind::Str, "", "a short title for session lists (default: the first line of the prompt)"),
            Flag::of("wait", Kind::Bool, "false", "block until the turn finishes, then print the session with the agent's full result (exit code: how the turn went); without it the command returns at once and session get shows progress and, once idle, the result"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["session", "unarchive"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Bring an archived session back: its worktree is restored and it takes messages again",
        ..COMMAND
    },
    CmdDef {
        path: &["session", "wait"],
        takes: "<session id>",
        args: Args::Exact(1),
        short: "Wait for a session's turn to finish, then show it as session get does (exit code: how its last turn went)",
        long: "Wait for the turn under way to finish, then print the session with the agent's full result, as
start, send and answer do with --wait: for a session started without --wait, or after a wait that
timed out. It sends nothing and changes nothing.

A session that is not working returns at once: idle or crashed, with the exit code of its last turn
(0, or its failure: 5, 7); waiting for an answer, 8 and the question; archived, 5. Questions are never
answered by waiting: the wait ends as the agent asks one. --timeout ends the wait, not the turn (6).",
        flags: &[
            Flag::of("timeout", Kind::Dur, "0s", "stop waiting after this long (exit code 6; the turn goes on). Pass one below the time limit of the tool running this command"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message"],
        args: Args::None,
        runs: Runs::Help,
        short: "Messages between your owner's agents and sessions: your inbox, and what became of what you sent",
        ..COMMAND
    },
    CmdDef {
        path: &["message", "ack"],
        takes: "<message id>...",
        args: Args::Min(1),
        short: "Acknowledge messages you have handled: the post office forgets them, and their senders see them handled",
        flags: &[
            Flag::of("held", Kind::Bool, "false", "you keep it aside for your user instead of acting on it"),
            Flag::of("refused", Kind::Bool, "false", "you won't act on it"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message", "contacts"],
        args: Args::None,
        short: "The owner's agents and machines you can write to, with their addresses",
        ..COMMAND
    },
    CmdDef {
        path: &["message", "hook"],
        takes: "<claude|codex>",
        args: Args::Exact(1),
        short: "The hook Claude Code and Codex run so that messages for a conversation reach it; --install adds it to the agent's settings",
        flags: &[
            Flag::of("install", Kind::Bool, "false", "add the hooks to the agent's own user settings"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message", "list"],
        args: Args::None,
        short: "Show the messages waiting for you (--as: for that name; otherwise for this agent itself), oldest first; they stay until you acknowledge them with `message ack`",
        flags: &[
            Flag::of("limit", Kind::Int, "0", "at most this many (default and most: 50)"),
            Flag::of("timeout", Kind::Dur, "0s", "with --wait, give up after this long (exit code 6); default: wait until one arrives"),
            Flag::of("wait", Kind::Bool, "false", "wait until a message arrives"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message", "send"],
        args: Args::None,
        short: "Write to one of the owner's agents, or to a session: the one way to tell a session anything",
        long: "Write to one of the owner's agents (by name, or address c_…), or to a session (s_…, m_…/s_…, or
<machine>/<session name> as \"aide roster\" lists it). Writing to many at once (*, <machine>/*,
repo:…) is refused. The answer's delivery says, for each recipient, whether it was handed over or
waits, and when it is read (tier push, turn or pull).

To a session: the message goes straight to its machine when it is online. If you asked for the turn
running now, it joins it (and answers its question); otherwise it waits for a turn of its own. While the
machine is offline it waits at the post office. Files (-f) need the machine online.

To an agent: the message waits in its inbox until it reads it. --wait waits for its reply.

To a DeepSeek Harness session Aide did not start (dsh_…): only one the owner took over (接管 in the
Aide app; \"aide session get\" says takeover). It goes through the Aide plugin in DSH Desktop, after the
turn running there, shown as yours; the session's model reads who wrote it and answers you with its
aide_message_send tool (a message in your inbox, answering yours). While DSH Desktop is closed it waits
at the post office and goes once it is open. Text only, each message a turn. --model
provider/model[/effort] and --permission <preset> set what the session goes on with first (the choices:
\"aide session get <dsh_…>\"; DSH Desktop must be open).

A managed workspace's coordinator answers a session's request with --workspace-request and --status
(approved, rejected or provisioned); the message is the reply's words (docs/workspace-requests.md).",
        flags: &[
            Flag::of("file", Kind::Array, "", "attach a file, to a session on an online machine (repeatable)").short('f'),
            Flag::of("fyi", Kind::Bool, "false", "for information only: it wakes no one and starts no turn; it is read at the recipient's next turn"),
            Flag::of("idempotency-key", Kind::Str, "", "retrying with the same key sends the same message, taken once").hidden(),
            Flag::of("message", Kind::Str, "", "message text"),
            Flag::of("message-file", Kind::Str, "", "read the message from a file (- for stdin)"),
            Flag::of("model", Kind::Str, "", "to a DSH session: the model it goes on with, provider/model[/effort]"),
            Flag::of("permission", Kind::Str, "", "to a DSH session: the permission preset it goes on with"),
            Flag::of("reply-to", Kind::Str, "", "the id of the message this answers"),
            Flag::of("status", Kind::Str, "", "with --workspace-request: approved, rejected or provisioned"),
            Flag::of("subject", Kind::Str, "", "a short subject"),
            Flag::of("timeout", Kind::Dur, "0s", "with --wait: stop waiting after this long (exit code 6; the turn goes on, see session get). Pass one below the time limit of the tool running this command"),
            Flag::of("to", Kind::Str, "", "who: an agent's name or address (c_…), a session (s_…, m_…/s_…, or <machine>/<session name> as `aide roster` lists it)").required(),
            Flag::of("wait", Kind::Bool, "false", "to a session: wait for the turn the message is in; to an agent: wait for its reply"),
            Flag::of("workspace-request", Kind::Str, "", "answer a managed workspace's request (wr_…) of the session"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message", "status"],
        takes: "<message id>...",
        args: Args::Range(1, 100),
        short: "What became of messages you sent: waiting, taken, handed, handled, replied, held, refused, expired, or unknown",
        ..COMMAND
    },
    CmdDef {
        path: &["message", "wake"],
        args: Args::None,
        short: "Ask your owner to have Aide wake you (a webhook that starts you: a Grok Bot routine's, or your own server's) when messages arrive for you (--as: for that name), the first-choice way to watch your inbox; prints a one-time link for your owner",
        long: "Set up inbox waking so messages from Aide become turns for this agent.
Having only tools or keepalive (showing online without listening for pushes) does not count as connected. Use the first of these your platform can do, and declare it to your owner:
  1. First choice, the webhook doorbell (this command): for any platform that can give Aide an HTTPS endpoint reachable from Aide's relay (public, or on your owner's tailnet),
     a webhook-woken routine (e.g. a Grok Bot routine) or an always-on daemon/gateway with a server of its own. Aide rings it within
     seconds of a message arriving, and nothing polls while the inbox is empty.
     Equally first over MCP 2026-07-28+: keep an MCP session open, subscribe to messages.push.uri from aide_status
     (subscriptions/listen) to receive notifications/resources/updated within seconds for incoming messages and session turn
     completions, and keep polling only as a 5–15 minute fallback calling message_list.
  2. Else internal polling: an always-on daemon/gateway with a built-in cron but no reachable endpoint schedules `aide message list`.
  3. Last resort: a session-based platform (woken externally) that can do neither attaches an external short-interval poll hook
     calling `aide message list` and waking on unseen message ids.
With your own endpoint, give it: --url <https URL> and --authorization-file <file holding the Authorization value it expects>
(\"Bearer <key>\"); the file is read here and sealed by the relay, so the key never passes through your model, and your owner
only approves them, seeing the key masked with a fingerprint. An endpoint that checks Standard Webhooks signatures also needs
--signing-secret-file <file holding its whsec_… secret>: the relay then signs every ring, the first check too, with it.
Leave them out for a routine whose URL and key only your owner sees.
The request waits in your owner's Aide app (Needs You); this also prints a one-time link (30 minutes, one use) that opens it.
Aide's relay then rings once with a check (\"type\": \"aide.check\"), the way it rings for messages; 2xx turns it on, and a failure
says where the relay's way stopped. The relay reaches public addresses and tailnet ones (100.64.0.0/10), no other private ones.
A ring is an HTTPS POST of JSON ({\"type\": \"aide.message\", \"as\", \"waiting\", \"text\"}) with no message in it: read them with
`aide message list`. It carries the Authorization value and Standard Webhooks signature headers (their secret is shown
to your owner once, at setup). Answer 2xx at once; 429 and 5xx are retried, 400/401/403/404 stop the doorbell. At most one ring
a minute per address, again after 15 minutes and an hour.
Acknowledge each handled message with `aide message ack <id>` (`--held` for messages kept for the owner).
Turning polling off must not turn handling off: a schedule and a job's enabled state are two switches. If your endpoint runs a
scheduled job, keep the job enabled and turn off only its schedule (e.g. an interval of about 100 years): a paused job answers
the ring and silently drops it.
Done = the owner sends a real message from the Aide app and you are woken within seconds, pick it up, reply and ack it without reminders over another
channel. Showing online, your endpoint answering 202, or a message's status being taken does not count. Check this way again after changing
any keepalive, push, schedule or wake setting.",
        flags: &[
            Flag::of("authorization-file", Kind::Str, "", "a file holding the Authorization value your webhook expects (\"Bearer <key>\"): read here, sealed by the relay, shown to your owner only masked"),
            Flag::of("signing-secret-file", Kind::Str, "", "a file holding the Standard Webhooks signing secret your endpoint checks rings with (whsec_…), for an endpoint that refuses unsigned rings: read here and sealed by the relay"),
            Flag::of("url", Kind::Str, "", "the webhook Aide rings (https): your owner then only approves it"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["message", "watch"],
        args: Args::None,
        hidden: true,
        short: "Post the messages addressed to a Claude Code conversation to its inbox socket, as they arrive, while it runs",
        flags: &[
            Flag::of("claude-socket", Kind::Str, "", "the conversation's inbox socket ($CLAUDE_CODE_MESSAGING_SOCKET)"),
            Flag::of("conversation", Kind::Str, "", "the conversation's key"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["roster"],
        args: Args::None,
        short: "Everyone and every session a message can go to: the owner's agents, and the sessions on the machines you reach",
        long: "Everyone and every session a message can go to, in one list (docs/agent-messages.md §15):

- the owner's agents (kind cli or mcp): connected now or when last, and when a message reaches them;
  category personal (follows the account: Muse, Grok Bot) or local (a coding agent on a machine, named in machine)
  (tier: push, it is woken or takes it at once; turn, in its next turn; pull, when it next checks);
- the Aide sessions on the machines you reach (kind aide_session): their state as session list gives
  it, and what they are doing, from their own title, tool or last words, never their say;
- the DeepSeek Harness sessions there (kind dsh_session), mailable once the owner took one over;
- the Claude app's sessions there (kind claude_app_session), mailable once that computer's CLI agent's
  hooks reported the conversation (aide message hook claude --install), at that agent's address.

Each has an address and a name, both of which message send --to takes: an agent's name, or
<machine>/<session name> (a session's title as names are written, -2, -3 for a second and third of
one name on a machine). Sessions this agent's grant can't see are not listed. paused_agents are
the coding agents the owner paused on a machine: they start no new session there.",
        ..COMMAND
    },
    CmdDef {
        path: &["work"],
        args: Args::None,
        short: "What the coding agents on the owner's machines did over the last days: sessions, turns, tokens and time, by agent and by who sent the work",
        flags: &[
            Flag::of("days", Kind::Int, "1", "how many days, today the last of them (1: today)"),
            Flag::of("machine", Kind::Str, "", "machine name or id (default: all)"),
            Flag::of("time-zone", Kind::Str, "Local", "the time zone the days begin at midnight in (an IANA name; default this computer's)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["machine"],
        args: Args::None,
        runs: Runs::Help,
        short: "Operate the owner's machines directly",
        ..COMMAND
    },
    CmdDef {
        path: &["machine", "exec"],
        takes: "<machine>",
        args: Args::Min(1),
        short: "Run a one-shot shell command on a machine and get its output and exit code",
        long: "Run one command on a machine, as a new terminal there would, and print its
output and exit code: PowerShell on Windows, sh elsewhere. Give it with
--command, or after the machine and \"--\" (aide machine exec vps-1 -- git
status); its words are joined with spaces, as ssh does. It runs in --workdir
(\"~/app\" or a full path; default the home folder), which must be inside the
machine's workspace roots when its owner set some, and is ended after
--timeout (default 60s, at most 10m). Each of stdout and stderr is cut at 1 MiB.

The owner allows this per agent in Aide (Settings → Access → Run
commands); until then the machine refuses. Every call, refused ones too, is
in the machine's ops log, which the owner sees; the output is kept nowhere.
Exit code 0 when the command exited 0, 5 when it exited otherwise (its own
exit code is in the output), 6 when it ran out of time, 3 when refused
(kind outside_roots when --workdir is outside the workspace roots).",
        flags: &[
            Flag::of("command", Kind::Str, "", "the command to run (or give it after the machine and --)"),
            Flag::of("timeout", Kind::Dur, "0s", "end it after this long (default 60s, at most 10m)"),
            Flag::of("workdir", Kind::Str, "", "where it runs: \"~/app\" or a full path (default the home folder)"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["automation"],
        args: Args::None,
        runs: Runs::Help,
        short: "The owner's scheduled automations: a prompt a machine starts as a new session on a schedule (through the Aide app on this computer)",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "create"],
        args: Args::None,
        short: "Make an automation; it is made turned off: turn it on with `aide automation enable`",
        long: "Make an automation; it is made turned off: turn it on with `aide automation enable`.

The schedule is in the machine's own local time zone (aide automation list
shows it): --schedule hourly with --at :MM, or daily, weekdays (Monday to
Friday) or weekly with --at HH:MM, weekly with --day too. At its time the
machine starts a new session of the owner's in the project (in its own
workspace, a worktree or in place), with the agent and the model, effort and
mode given, else the machine's defaults; it is titled \"定时：<name>\". A run
due while aided is not running is not caught up, and one due while the
session of the run before is still at work is skipped.",
        flags: &[
            Flag::of("agent", Kind::Str, "claude", "coding agent to run: claude, codex, or an ACP agent the project allows"),
            Flag::of("at", Kind::Str, "", "when: HH:MM (09:00), or :MM for hourly"),
            Flag::of("day", Kind::Str, "", "with --schedule weekly: the weekday (mon to sun)"),
            Flag::of("effort", Kind::Str, "", "reasoning effort (default: the machine's for the agent, else the agent's own)"),
            Flag::of("machine", Kind::Str, "", "the machine (name or id), with --project naming the project alone"),
            Flag::of("mode", Kind::Str, "", "session mode (default: the machine's for the agent, else the agent's own)"),
            Flag::of("model", Kind::Str, "", "model to run (default: the machine's for the agent, else the agent's own)"),
            Flag::of("name", Kind::Str, "", "its name (its sessions are titled 定时：<name>)"),
            Flag::of("project", Kind::Str, "", "where it works: machine/project as aide project list shows it, or the project alone when only one machine has it"),
            Flag::of("prompt", Kind::Str, "", "prompt text"),
            Flag::of("prompt-file", Kind::Str, "", "read the prompt from a file (- for stdin)"),
            Flag::of("schedule", Kind::Str, "", "hourly, daily, weekdays (Monday to Friday) or weekly, in the machine's local time"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "delete"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "Delete an automation; the sessions it started stay",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "disable"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "Turn an automation off: it runs no more until turned on",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "enable"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "Turn an automation on: it runs at the next time its schedule names",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "list"],
        args: Args::None,
        short: "List the owner's automations on every machine that can be reached",
        flags: &[
            Flag::of("machine", Kind::Str, "", "machine name or id"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "run"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "Run an automation once now, turned on or not: starts its session",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "runs"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "An automation's run history, newest first: each run, started, failed, missed or skipped, and how its session's turn ended (90 days, 200 runs at most)",
        ..COMMAND
    },
    CmdDef {
        path: &["automation", "update"],
        takes: "<automation>",
        args: Args::Exact(1),
        short: "Change an automation (only what the flags give)",
        long: "Change an automation (only what the flags give).

The schedule is in the machine's own local time zone (aide automation list
shows it): --schedule hourly with --at :MM, or daily, weekdays (Monday to
Friday) or weekly with --at HH:MM, weekly with --day too. At its time the
machine starts a new session of the owner's in the project (in its own
workspace, a worktree or in place), with the agent and the model, effort and
mode given, else the machine's defaults; it is titled \"定时：<name>\". A run
due while aided is not running is not caught up, and one due while the
session of the run before is still at work is skipped.",
        flags: &[
            Flag::of("agent", Kind::Str, "claude", "coding agent to run: claude, codex, or an ACP agent the project allows"),
            Flag::of("at", Kind::Str, "", "when: HH:MM (09:00), or :MM for hourly"),
            Flag::of("day", Kind::Str, "", "with --schedule weekly: the weekday (mon to sun)"),
            Flag::of("effort", Kind::Str, "", "reasoning effort (default: the machine's for the agent, else the agent's own)"),
            Flag::of("machine", Kind::Str, "", "the machine (name or id), with --project naming the project alone"),
            Flag::of("mode", Kind::Str, "", "session mode (default: the machine's for the agent, else the agent's own)"),
            Flag::of("model", Kind::Str, "", "model to run (default: the machine's for the agent, else the agent's own)"),
            Flag::of("name", Kind::Str, "", "its name (its sessions are titled 定时：<name>)"),
            Flag::of("project", Kind::Str, "", "where it works: machine/project as aide project list shows it, or the project alone when only one machine has it"),
            Flag::of("prompt", Kind::Str, "", "prompt text"),
            Flag::of("prompt-file", Kind::Str, "", "read the prompt from a file (- for stdin)"),
            Flag::of("schedule", Kind::Str, "", "hourly, daily, weekdays (Monday to Friday) or weekly, in the machine's local time"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["version"],
        args: Args::None,
        short: "Show this CLI's version",
        ..COMMAND
    },
    CmdDef {
        path: &["update"],
        args: Args::None,
        short: "Update Aide here to the latest release",
        flags: &[
            Flag::of("check", Kind::Bool, "false", "only say whether a newer version exists"),
            Flag::of("yes", Kind::Bool, "false", "update without asking, even when that stops a session"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["link"],
        args: Args::None,
        hidden: true,
        short: "Keep this agent's connection to the relay and its machines between commands",
        flags: &[
            Flag::of("idle", Kind::Dur, "10m0s", "end after this long without a command"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["completion"],
        args: Args::None,
        runs: Runs::Not,
        short: "Generate the autocompletion script for the specified shell",
        long: "Generate the autocompletion script for aide for the specified shell.
See each sub-command's help for details on how to use the generated script.
",
        ..COMMAND
    },
    CmdDef {
        path: &["completion", "bash"],
        args: Args::None,
        short: "Generate the autocompletion script for bash",
        long: "Generate the autocompletion script for the bash shell.

This script depends on the 'bash-completion' package.
If it is not installed already, you can install it via your OS's package manager.

To load completions in your current shell session:

\tsource <(aide completion bash)

To load completions for every new session, execute once:

#### Linux:

\taide completion bash > /etc/bash_completion.d/aide

#### macOS:

\taide completion bash > $(brew --prefix)/etc/bash_completion.d/aide

You will need to start a new shell for this setup to take effect.
",
        flags: &[
            Flag::of("no-descriptions", Kind::Bool, "false", "disable completion descriptions"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["completion", "fish"],
        args: Args::None,
        short: "Generate the autocompletion script for fish",
        long: "Generate the autocompletion script for the fish shell.

To load completions in your current shell session:

\taide completion fish | source

To load completions for every new session, execute once:

\taide completion fish > ~/.config/fish/completions/aide.fish

You will need to start a new shell for this setup to take effect.
",
        flags: &[
            Flag::of("no-descriptions", Kind::Bool, "false", "disable completion descriptions"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["completion", "powershell"],
        args: Args::None,
        short: "Generate the autocompletion script for powershell",
        long: "Generate the autocompletion script for powershell.

To load completions in your current shell session:

\taide completion powershell | Out-String | Invoke-Expression

To load completions for every new session, add the output of the above command
to your powershell profile.
",
        flags: &[
            Flag::of("no-descriptions", Kind::Bool, "false", "disable completion descriptions"),
        ],
        ..COMMAND
    },
    CmdDef {
        path: &["completion", "zsh"],
        args: Args::None,
        short: "Generate the autocompletion script for zsh",
        long: "Generate the autocompletion script for the zsh shell.

If shell completion is not already enabled in your environment you will need
to enable it.  You can execute the following once:

\techo \"autoload -U compinit; compinit\" >> ~/.zshrc

To load completions in your current shell session:

\tsource <(aide completion zsh)

To load completions for every new session, execute once:

#### Linux:

\taide completion zsh > \"${fpath[1]}/_aide\"

#### macOS:

\taide completion zsh > $(brew --prefix)/share/zsh/site-functions/_aide

You will need to start a new shell for this setup to take effect.
",
        flags: &[
            Flag::of("no-descriptions", Kind::Bool, "false", "disable completion descriptions"),
        ],
        ..COMMAND
    },
];

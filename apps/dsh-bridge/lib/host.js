// What the bridge asks of the DSH Host it runs in, through the services DSH
// itself exposes in-process (the same ones Agents Anywhere's bridge calls):
// the session controller's prompt, in queue mode, and the live Agent's
// cancel; and the workspace registry's attachSession, which puts a session
// Aide started in DSH Desktop's sidebar (工单 #279), and its archiveSession
// and unarchiveSession, which archive one as Aide does. Nothing here reads or
// writes DSH's files, and nothing takes a session's write lock behind DSH's
// back: a prompt goes to the Host that owns the session, as one typed in its
// own window would.
//
// Checked against DSH 0.2.2-rc.5 and 0.3.0-rc.2 (工单 #279): every service
// below has the same shape in both, but sessionProjections.snapshot, which
// 0.3.0 keeps as a deprecated name of getProjections. The archive set and
// its errors (by name) are the same in 0.2.2-rc.1 and 0.3.0-rc.2.
/** A refusal the bridge reports with its code (BridgeError on the wire). */
export class BridgeError extends Error {
    code;
    constructor(code, message) {
        super(message);
        this.code = code;
    }
}
/** The Host as DSH's own services give it. */
export class DshHost {
    ctx;
    constructor(ctx) {
        this.ctx = ctx;
    }
    controller() {
        const c = this.ctx.get("sessionController");
        return typeof c?.prompt === "function" ? c : undefined;
    }
    agents() {
        const a = this.ctx.get("agents");
        return typeof a?.get === "function" ? a : undefined;
    }
    services() {
        return { sessionController: this.controller() !== undefined, agents: this.agents() !== undefined };
    }
    state(sessionId) {
        const agent = this.agents()?.get(sessionId);
        return { live: agent !== undefined, status: agent?.status ?? "" };
    }
    get(name) {
        return (this.ctx.get(name) ?? undefined);
    }
    /** The model the session's next step uses, from DSH's modelSelection projection. */
    modelSelection(session) {
        const p = this.get("sessionProjections");
        const read = p?.getProjections ?? p?.snapshot;
        return read?.call(p, session, ["modelSelection"]).values.modelSelection?.next ?? undefined;
    }
    async attach(sessionId, title) {
        const registry = this.get("workspaceRegistry");
        if (typeof registry?.resolveByPath !== "function" || typeof registry.create !== "function") {
            throw new BridgeError("unavailable", "this DSH keeps no workspaces (not DSH Desktop's profile?)");
        }
        // The header as DSH has it: live in this Host, or as its other process wrote it.
        const sessions = this.get("sessions");
        let header = typeof sessions?.get === "function" ? sessions.get(sessionId)?.header : undefined;
        if (!header) {
            const persistence = this.get("sessionPersistence");
            if (typeof persistence?.stat !== "function")
                throw new BridgeError("unavailable", "this DSH has no session store a plugin can read");
            header = (await persistence.stat(sessionId))?.header;
        }
        // Not written yet: DSH writes a session once its first message is in.
        if (!header)
            throw new BridgeError("not-found", "DSH has not written this session yet");
        if (header.origin === "subagent" || header.origin === "side")
            throw new BridgeError("bad-request", "a subagent's or side conversation's session has no place of its own in the sidebar");
        if (!header.cwd)
            throw new BridgeError("bad-request", "the session names no folder it works in");
        let ws;
        try {
            ws = await registry.resolveByPath(header.cwd);
        }
        catch (e) {
            // The folder is gone (a worktree removed): no workspace can take the session.
            throw new BridgeError("gone", `the session's folder ${header.cwd} is gone: ${dshMessage(e)}`);
        }
        const created = ws === undefined;
        try {
            ws ??= await registry.create(header.cwd, title || undefined);
        }
        catch (e) {
            throw new BridgeError("failed", `DSH did not make a workspace for ${header.cwd}: ${dshMessage(e)}`);
        }
        const added = !ws.sessionIds.includes(sessionId);
        try {
            await ws.attachSession(sessionId);
        }
        catch (e) {
            throw new BridgeError("failed", `DSH did not put the session in the workspace ${ws.path}: ${dshMessage(e)}`);
        }
        if (added)
            await this.publish(sessionId);
        return { workspaceId: ws.id, path: ws.path, title: ws.title ?? "", created, added };
    }
    async archive(sessionId, archived) {
        const registry = this.get("workspaceRegistry");
        if (typeof registry?.archiveSession !== "function" || typeof registry.unarchiveSession !== "function") {
            throw new BridgeError("unavailable", "this DSH keeps no archive a plugin can set (not DSH Desktop's profile?)");
        }
        const was = registry.archivedSessionIds?.includes(sessionId);
        try {
            // No stopActivity: a session at work in DSH stays as it is, and Aide asks again later.
            if (archived)
                await registry.archiveSession(sessionId);
            else
                await registry.unarchiveSession(sessionId);
        }
        catch (e) {
            const name = e instanceof Error ? e.name : "";
            if (name === "WorkspaceUnknownSessionError")
                throw new BridgeError("not-found", dshMessage(e));
            if (name === "WorkspaceActiveSessionError")
                throw new BridgeError("busy", dshMessage(e));
            throw new BridgeError("failed", `DSH did not ${archived ? "archive" : "unarchive"} the session: ${dshMessage(e)}`);
        }
        return { archived, changed: was === undefined ? true : was !== archived };
    }
    // An open DSH Desktop window lists a session another process wrote only
    // when it pulls the list again (a restart or a reconnect); a workspace
    // member without its row waits for it. So the row goes out as DSH's own
    // session-controller announces a session that became visible
    // (api-session/added, with the row its session.list gives). Best effort:
    // the session is in its workspace either way.
    async publish(sessionId) {
        if (typeof this.ctx.emit !== "function" || this.get("sessions")?.get?.(sessionId))
            return; // a live one is listed already
        const controller = this.controller();
        if (typeof controller?.list !== "function")
            return;
        try {
            const { items } = await controller.list({}, AbortSignal.timeout(10_000));
            const row = items.find((i) => i.sessionId === sessionId);
            if (row)
                this.ctx.emit("api-session/added", row);
        }
        catch {
            // Shown once the window pulls its list again.
        }
    }
    async options(sessionId) {
        const llm = this.get("llm");
        const presets = this.get("permissionPresets");
        const models = [];
        for (const p of llm?.listProviders() ?? []) {
            let list = [];
            try {
                list = await llm.listModels(p.id);
            }
            catch {
                continue; // a provider DSH can't list now (no key, offline): left out, as DSH's own picker does
            }
            for (const m of list) {
                let efforts = [];
                try {
                    efforts = ((await llm.resolveModelInfo(p.id, m.id)).reasoning?.efforts ?? []).map((e) => e.id);
                }
                catch {
                    // its efforts not known: the model's default only
                }
                models.push({ provider: p.id, providerName: p.name || p.id, model: m.id, modelName: m.name || m.id, efforts });
            }
        }
        const permissions = (presets?.catalog().options ?? [])
            .filter((o) => o.value !== "custom")
            .map((o) => ({ id: o.value, name: o.name || o.value, description: o.description ?? "" }));
        const current = {};
        const agent = this.agents()?.get(sessionId);
        if (agent?.session !== undefined) {
            const next = this.modelSelection(agent.session);
            if (next)
                current.model = { provider: next.provider, model: next.model, effort: next.reasoningEffort ?? "" };
            const perm = presets?.current(agent.session);
            if (perm)
                current.permission = perm;
        }
        return { models, permissions, current };
    }
    /** Sets the model and permission preset selections name on the session, as DSH's own pickers do (and Agents Anywhere). */
    async select(sessionId, sel, signal) {
        const controller = this.controller();
        if (typeof controller.resolveAgent !== "function")
            throw new BridgeError("unavailable", "this DSH can't set a session's model or permissions from a plugin");
        const found = await controller.resolveAgent(sessionId);
        if ("error" in found)
            throw new BridgeError("not-found", "DSH could not open this session to set its model or permissions");
        const agent = found.agent;
        signal.throwIfAborted();
        if (sel.model) {
            const llm = this.get("llm");
            if (!llm || typeof controller.selectModel !== "function")
                throw new BridgeError("unavailable", "this DSH has no model service a plugin can use");
            const want = { provider: sel.model.provider, model: sel.model.model, ...(sel.model.effort ? { reasoningEffort: sel.model.effort } : {}) };
            try {
                await llm.resolveCallConfig(want);
            }
            catch {
                throw new BridgeError("bad-request", `DSH does not offer ${sel.model.provider}/${sel.model.model}${sel.model.effort ? ` (${sel.model.effort})` : ""}`);
            }
            const now = this.modelSelection(agent.session);
            if (!now || now.provider !== want.provider || now.model !== want.model || (now.reasoningEffort ?? "") !== (sel.model.effort ?? "")) {
                await controller.selectModel({ sessionId, ...want });
            }
        }
        if (sel.permission) {
            const presets = this.get("permissionPresets");
            if (!presets || !presets.names.includes(sel.permission) || sel.permission === "custom")
                throw new BridgeError("bad-request", `DSH has no permission preset ${sel.permission}`);
            if (presets.current(agent.session) !== sel.permission) {
                const commands = this.get("commands");
                if (!commands?.find(agent, "permission"))
                    throw new BridgeError("unavailable", "this session has no /permission command");
                const r = await commands.execute(agent, `/permission ${sel.permission}`, [], signal);
                // 0.3.0 says why (a veto's reason) in the result's text.
                if (r?.result.kind !== "success")
                    throw new BridgeError("failed", `DSH did not switch the permission preset to ${sel.permission}${r?.result.text ? `: ${r.result.text}` : ""}`);
            }
        }
    }
    async prompt(sessionId, requestId, text, signal, selections) {
        const controller = this.controller();
        if (!controller)
            throw new BridgeError("unavailable", "this DSH has no session controller (a profile without the Web/Desktop surface)");
        if (selections?.model || selections?.permission) {
            try {
                await this.select(sessionId, selections, signal);
            }
            catch (e) {
                if (signal.aborted)
                    throw new BridgeError("timeout", "DSH did not take the model or permissions in time");
                throw e instanceof BridgeError ? e : new BridgeError(dshCode(e), dshMessage(e));
            }
        }
        try {
            await controller.prompt({ sessionId, requestId, mode: "queue", content: [{ type: "text", text }] }, signal);
        }
        catch (e) {
            if (signal.aborted)
                throw new BridgeError("timeout", "DSH did not accept the message in time");
            throw new BridgeError(dshCode(e), dshMessage(e));
        }
        // Written through now, as DSH's own window does after a prompt.
        const agent = this.agents()?.get(sessionId);
        const sessions = this.ctx.get("sessions");
        if (agent?.session !== undefined && typeof sessions?.flush === "function") {
            await sessions.flush(agent.session).catch(() => { });
        }
    }
    cancel(sessionId) {
        const agent = this.agents()?.get(sessionId);
        if (!agent)
            return false;
        agent.cancel({ kind: "user" });
        return true;
    }
}
// DSH's remote errors carry a code such as session/agent-busy or
// session/not-found; anything else is just "failed".
function dshCode(e) {
    const code = typeof e === "object" && e !== null ? e.code : undefined;
    if (typeof code !== "string")
        return "failed";
    if (code.endsWith("not-found"))
        return "not-found";
    if (code.endsWith("agent-busy"))
        return "busy";
    if (code.endsWith("writer-held") || code.endsWith("owned"))
        return "held";
    return "failed";
}
function dshMessage(e) {
    const m = e instanceof Error ? e.message : String(e);
    const code = typeof e === "object" && e !== null ? e.code : undefined;
    return typeof code === "string" && !m.includes(code) ? `${code}: ${m}` : m;
}

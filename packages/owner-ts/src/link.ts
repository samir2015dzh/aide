// Staying connected to the relay, and the tunnels through it (PORT-SPEC §2.5, M9 and M10; aide-owner's stay_connected,
// relay, connectOrKeep; peer.Client.Machine): one relay connection at a time, dialed again after it drops (1 s, then
// twice as long each time, up to 10 s); one control client on it; one tunnel per machine, shared by the calls at the
// same time, dropped when a call through it fails; all of them gone with the connection they ran on.

import type { DeviceKey, TlsCrypto } from "./crypto";
import { H2Client } from "./h2";
import { RootChain, Trust } from "./identity";
import { connect, ConnectError, Identity, RelayConnection } from "./relay";
import type { WsDialer } from "./relay";
import { openTunnel, TunnelCancel } from "./tunnel";

/** What the link tells its owner. */
export interface LinkEvents {
  /** A new connection is up (not a kept one): the replica starts its sources on it. */
  connected(): void;
  /** The connection dropped. */
  disconnected(why: Error): void;
  /** The relay refused this device at admission (it may have been removed). */
  refused(e: Error): void;
  /** A machine tunnel verified a longer root chain that should be persisted. */
  chainChanged(chain: RootChain): void;
}

/** Rejects with an "unavailable" ConnectError once ms pass first. */
export function within<T>(p: Promise<T>, ms: number, what: string): Promise<T> {
  return new Promise<T>((done: (v: T) => void, fail: (e: Error) => void) => {
    const timer = setTimeout(() => {
      fail(timedOut(what));
    }, ms);
    p.then((v: T) => {
      clearTimeout(timer);
      done(v);
    }, (e: Error) => {
      clearTimeout(timer);
      fail(e);
    });
  });
}

function timedOut(what: string): Error {
  return new ConnectError("deadline_exceeded", what + " timed out");
}

export function sleep(ms: number): Promise<void> {
  return new Promise<void>((done: () => void) => {
    setTimeout(done, ms);
  });
}

/** How long a tunnel's TLS and HTTP/2 may take to come up (openRelayTunnel). */
const TUNNEL_TIMEOUT = 20000;
/** How often an idle relay connection is pinged, and how long the answer may take (yamux's keepalive). */
const KEEPALIVE = 30000;
const KEEPALIVE_TIMEOUT = 10000;

export class RelayLink {
  private c: TlsCrypto;
  private ws: WsDialer;
  private key: DeviceKey;
  private id: Identity;
  private trust: Trust;
  private events: LinkEvents;
  private conn: RelayConnection | null = null;
  private dialing: Promise<RelayConnection> | null = null;
  private ctl: Promise<H2Client> | null = null;
  private tunnels: Map<string, Promise<H2Client>> = new Map<string, Promise<H2Client>>();
  private stopped: boolean = false;
  private running: boolean = false;
  private wake: (() => void) | null = null;

  constructor(c: TlsCrypto, ws: WsDialer, key: DeviceKey, id: Identity, trust: Trust, events: LinkEvents) {
    this.c = c;
    this.ws = ws;
    this.key = key;
    this.id = id;
    this.trust = trust;
    this.events = events;
  }

  /** Whether a connection is up now. */
  connected(): boolean {
    return this.conn !== null && !this.conn.session.isClosed();
  }

  /** The connection, dialing one when there is none (callers at the same time share the dial). */
  relay(): Promise<RelayConnection> {
    if (this.stopped) return Promise.reject(new ConnectError("unavailable", "signed out"));
    const c = this.conn;
    if (c !== null && !c.session.isClosed()) return Promise.resolve(c);
    if (this.dialing !== null) return this.dialing;
    const d = this.dial();
    this.dialing = d;
    d.then(() => {
      this.dialing = null;
    }, () => {
      this.dialing = null;
    });
    return d;
  }

  private async dial(): Promise<RelayConnection> {
    let c: RelayConnection;
    try {
      c = await connect(this.key, this.ws, this.id);
    } catch (e) {
      const err = e instanceof Error ? e : new Error("relay unreachable");
      if (err instanceof ConnectError && err.code === "permission_denied") this.events.refused(new Error(err.message));
      throw new ConnectError("unavailable", "relay unreachable: " + err.message);
    }
    if (this.stopped) {
      c.close();
      throw new ConnectError("unavailable", "signed out");
    }
    this.use(c);
    return c;
  }

  /** Makes c the connection: any previous connection's control client and tunnels go with it. */
  private use(c: RelayConnection): void {
    const old = this.conn;
    this.conn = c;
    if (old !== null && old !== c) {
      this.ctl = null;
      this.dropTunnels();
      old.close();
    }
    c.session.onEnd = (why: Error) => {
      if (this.conn === c) {
        this.conn = null;
        this.ctl = null;
        this.dropTunnels();
        this.events.disconnected(why);
      }
      const w = this.wake;
      if (w !== null) w();
    };
    this.events.connected();
  }

  private dropTunnels(): void {
    const old = this.tunnels;
    this.tunnels = new Map<string, Promise<H2Client>>();
    old.forEach((t: Promise<H2Client>) => {
      t.then((h: H2Client) => { h.close(); }, () => {});
    });
  }

  /**
   * Stays connected (stayConnected): dials, waits for the connection to end, dials again after 1 s, twice as long
   * each time it fails, up to 10 s; pings the connection while it is up and closes it when the ping goes unanswered.
   */
  async run(): Promise<void> {
    if (this.running) return;
    this.running = true;
    let backoff = 1000;
    while (!this.stopped) {
      let c: RelayConnection | null = null;
      try {
        c = await this.relay();
        backoff = 1000;
      } catch (e) {
        // unreachable: tried again below
      }
      if (c !== null) {
        await this.watch(c);
        continue;
      }
      await this.nap(backoff);
      backoff = Math.min(backoff * 2, 10000);
    }
    this.running = false;
  }

  /** Waits for c to end, pinging it every KEEPALIVE. */
  private async watch(c: RelayConnection): Promise<void> {
    while (!this.stopped && this.conn === c && !c.session.isClosed()) {
      await this.nap(KEEPALIVE);
      if (this.stopped || this.conn !== c || c.session.isClosed()) break;
      try {
        await c.session.ping(KEEPALIVE_TIMEOUT);
      } catch (e) {
        c.close();
      }
    }
  }

  /** Sleeps ms, or less when the connection ends or the link is told to look again. */
  private nap(ms: number): Promise<void> {
    return new Promise<void>((done: () => void) => {
      const timer = setTimeout(() => {
        this.wake = null;
        done();
      }, ms);
      this.wake = () => {
        clearTimeout(timer);
        this.wake = null;
        done();
      };
    });
  }

  /**
   * Back in the foreground (connectOrKeep): the kept connection is pinged while a new one is dialed; the first to
   * answer is kept, the other closed.
   */
  async resume(): Promise<void> {
    if (this.stopped) return;
    const kept = this.conn;
    if (kept === null || kept.session.isClosed()) {
      const w = this.wake;
      if (w !== null) w();
      return;
    }
    const pinged = kept.session.ping(5000).then((): boolean => true, (): boolean => false);
    const dialed = connect(this.key, this.ws, this.id).then((c: RelayConnection): RelayConnection | null => c, (): RelayConnection | null => null);
    const outcome = await new Promise<ResumeOutcome>((done: (v: ResumeOutcome) => void) => {
      let settled = false;
      let pending = 2;
      const checkDone = (): void => {
        pending--;
        if (!settled && pending === 0) {
          settled = true;
          done(new ResumeOutcome("", null));
        }
      };
      pinged.then((ok: boolean) => {
        if (ok && !settled) {
          settled = true;
          done(new ResumeOutcome("kept", null));
        } else {
          checkDone();
        }
      }, () => { checkDone(); });
      dialed.then((c: RelayConnection | null) => {
        if (c !== null && !settled) {
          settled = true;
          done(new ResumeOutcome("dialed", c));
        } else {
          if (c !== null) c.close();
          checkDone();
        }
      }, () => { checkDone(); });
    });
    if (this.stopped) {
      if (outcome.conn !== null) outcome.conn.close();
      return;
    }
    if (outcome.kind === "kept") {
      dialed.then((c: RelayConnection | null) => {
        if (c !== null) c.close();
      }, () => {});
      return;
    }
    if (outcome.kind === "dialed" && outcome.conn !== null) {
      this.use(outcome.conn);
      return;
    }
    kept.close();
  }

  /** The network changed (reconnect): a connection that answers a ping within 500 ms is kept, else redialed. */
  async networkChanged(): Promise<void> {
    const c = this.conn;
    if (c === null) {
      const w = this.wake;
      if (w !== null) w();
      return;
    }
    try {
      await c.session.ping(500);
    } catch (e) {
      c.close();
    }
  }

  /** The relay's control service (HTTP/2 on a CONTROL stream), one for the connection, opened again when it ends. */
  control(): Promise<H2Client> {
    const have = this.ctl;
    if (have !== null) return have;
    const p = this.openControl();
    this.ctl = p;
    p.then((h: H2Client) => {
      if (this.ctl !== p) {
        h.close();
        return;
      }
      if (h.isClosed()) {
        if (this.ctl === p) this.ctl = null;
        return;
      }
      h.onEnd = () => {
        if (this.ctl === p) this.ctl = null;
      };
    }, () => {
      if (this.ctl === p) this.ctl = null;
    });
    return p;
  }

  /** Drops the cached control client so the next call opens a fresh CONTROL stream. */
  forgetControl(): void {
    const c = this.ctl;
    if (c === null) return;
    this.ctl = null;
    c.then((h: H2Client) => { h.close(); }, () => {});
  }

  private async openControl(): Promise<H2Client> {
    const c = await this.relay();
    const s = await c.control();
    const h = new H2Client(s, s);
    await h.start();
    return h;
  }

  /** The tunnel to a machine (peer.Client.Machine): one per machine, shared while it comes up and after. */
  machine(machineId: string): Promise<H2Client> {
    const have = this.tunnels.get(machineId);
    if (have !== undefined) return have;
    const tunnels = this.tunnels;
    const p = this.openMachine(machineId);
    tunnels.set(machineId, p);
    p.then((h: H2Client) => {
      if (this.tunnels !== tunnels || tunnels.get(machineId) !== p) {
        h.close();
        return;
      }
      if (h.isClosed()) {
        if (tunnels.get(machineId) === p) tunnels.delete(machineId);
        return;
      }
      h.onEnd = () => {
        if (tunnels.get(machineId) === p) tunnels.delete(machineId);
      };
    }, () => {
      if (tunnels.get(machineId) === p) tunnels.delete(machineId);
    });
    return p;
  }

  private async openMachine(machineId: string): Promise<H2Client> {
    const c = await this.relay();
    const cancel = new TunnelCancel();
    const opened = openTunnel(this.c, this.key, this.id, this.trust, c, machineId, (chain: RootChain) => {
      this.events.chainChanged(chain);
    }, cancel);
    try {
      return await within(opened, TUNNEL_TIMEOUT, "the tunnel to " + machineId);
    } catch (e) {
      cancel.cancel();
      opened.then((h: H2Client) => { h.close(); }, () => {});
      throw e instanceof Error ? e : new Error("tunnel failed");
    }
  }

  /** Drops a machine's tunnel (a call through it failed): the next call opens another. */
  forget(machineId: string): void {
    const t = this.tunnels.get(machineId);
    if (t === undefined) return;
    this.tunnels.delete(machineId);
    t.then((h: H2Client) => { h.close(); }, () => {});
  }

  /** Opens tunnels to these machines now, ahead of the calls (c.Warm). */
  warm(machineIds: string[]): void {
    for (const m of machineIds) this.machine(m).catch(() => {});
  }

  /** Closes everything and stays closed (signed out, removed, or the app quitting). */
  stop(): void {
    this.stopped = true;
    const c = this.conn;
    this.conn = null;
    this.ctl = null;
    this.dropTunnels();
    if (c !== null) c.close();
    const w = this.wake;
    if (w !== null) w();
  }
}

class ResumeOutcome {
  kind: string;
  conn: RelayConnection | null;

  constructor(kind: string, conn: RelayConnection | null) {
    this.kind = kind;
    this.conn = conn;
  }
}

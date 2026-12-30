// The app's state and the owner role's calls (the other apps' AppModel): the owner role runs in this process
// (core/owner.ts), Watch keeps the world up to date while the app is in front, and each change bumps 'world' in
// AppStorage, which the pages read.

import { common } from '@kit.AbilityKit';
import { connection } from '@kit.NetworkKit';
import { util } from '@kit.ArkTS';
import { ConnectError } from '../core/relay';
import { Owner, Streaming } from '../core/owner';
import { AnswerQuestionRequest, InterruptSessionRequest, ListRoomMessagesRequest, LogInRequest, OpenDirectRoomRequest,
  PostRoomMessageRequest, RoomMessageRef, SendMessageRequest, SetupRequest, StartSessionRequest,
  StreamSessionEventsRequest, WatchResponse } from '../core/gen/local';
import { Room, RoomMessage } from '../core/gen/machine';
import { Answer, EventView, MarkSessionSeenRequest, SessionEvent, StartSessionRequest as SessionStart } from '../core/gen/session';
import { HarmonyPlatform } from '../platform/HarmonyPlatform';
import { World } from './World';
import { humanError, t } from './Words';

export const WORLD_KEY = 'world';

/** What a call came to: done, or why not in words. */
export class Outcome {
  error: string = '';
  sessionId: string = '';
  room: Room | null = null;
  message: RoomMessage | null = null;
  messages: RoomMessage[] = [];

  ok(): boolean {
    return this.error === '';
  }
}

/**
 * The id a message or a task goes out with: the same one while it is tried again, so that what did arrive, its answer
 * lost on the way, is not taken twice (the machine tells by it). Something else written is something new.
 */
export class SendKey {
  private written: string = '';
  private key: string = '';

  of(what: string): string {
    if (this.key === '' || what !== this.written) {
      this.written = what;
      this.key = util.generateRandomUUID();
    }
    return this.key;
  }

  /** It was taken: the same words next time are a new message. */
  taken(): void {
    this.key = '';
  }
}

function failed(e: Error, forLogin: boolean = false): Outcome {
  const o = new Outcome();
  if (e instanceof ConnectError) o.error = humanError(e.code, e.reason, e.message, forLogin);
  else o.error = humanError('unknown', '', '', forLogin);
  return o;
}

export class AppModel {
  world: World = new World();
  private owner: Owner | null = null;
  private watching: Streaming | null = null;
  private net: connection.NetConnection | null = null;
  private gen: number = 0;
  private starting: boolean = false;
  private paused: boolean = false;
  startFailure: string = '';

  isPaused(): boolean {
    return this.paused;
  }

  private notReadyError(): string {
    return this.startFailure !== '' ? this.startFailure
      : t('Aide is still starting on this phone. Try again in a moment.', 'Aide 还在启动中，请稍后再试。');
  }

  private bump(): void {
    AppStorage.setOrCreate<number>(WORLD_KEY, (AppStorage.get<number>(WORLD_KEY) ?? 0) + 1);
  }

  /** Starts the owner role (EntryAbility.onCreate); safe across warm process relaunch after onDestroy. */
  async start(context: common.Context): Promise<void> {
    if (this.owner !== null || this.starting) return;
    this.starting = true;
    const g = ++this.gen;
    let opened: Owner | null = null;
    let regNet: connection.NetConnection | null = null;
    try {
      const p = await HarmonyPlatform.open(context);
      const o = new Owner(p);
      opened = o;
      await o.start();
      if (this.gen !== g) {
        o.close();
        return;
      }
      const net = connection.createNetConnection();
      regNet = net;
      net.on('netAvailable', () => {
        void o.networkChanged();
      });
      net.on('netLost', () => {
        void o.networkChanged();
      });
      net.register(() => {});
      this.owner = o;
      this.net = net;
      opened = null;
      regNet = null;
      this.startFailure = '';
      if (this.paused) o.pause();
      else this.watch();
    } catch (e) {
      if (regNet !== null) {
        try { regNet.unregister(() => {}); } catch (_ignored) {}
      }
      if (opened !== null) opened.close();
      if (this.gen !== g) return;
      this.owner = null;
      this.startFailure = t('Aide could not start on this phone: reinstall the app, or tell us what happened.',
        'Aide 没能在这台手机上启动：请重装应用，或把情况告诉我们。');
      this.bump();
    } finally {
      if (this.gen === g) this.starting = false;
    }
  }

  /** In front again: the relay connection kept or redialed, the world followed again. */
  resume(): void {
    this.paused = false;
    if (this.owner !== null) {
      void this.owner.resume();
      this.watch();
    }
    this.bump();
  }

  /** In the background: the system suspends the app soon after, so the world is not followed. */
  pause(): void {
    this.paused = true;
    if (this.owner !== null) {
      const w = this.watching;
      this.watching = null;
      if (w !== null) w.cancel();
      this.owner.pause();
    }
    this.bump();
  }

  /** Ability destroyed: stops streams, owner role, and network listener, and resets state for warm relaunch. */
  close(): void {
    this.gen++;
    this.starting = false;
    this.paused = false;
    this.startFailure = '';
    const w = this.watching;
    this.watching = null;
    if (w !== null) w.cancel();
    const o = this.owner;
    this.owner = null;
    if (o !== null) o.close();
    const net = this.net;
    this.net = null;
    if (net !== null) {
      try { net.unregister(() => {}); } catch (_ignored) {}
    }
    this.world = new World();
  }

  /** Signs out while keeping the device key so signing back in reuses it without leaving a ghost device on the relay. */
  async signOut(): Promise<Outcome> {
    const o = this.owner;
    if (o === null) {
      const out = new Outcome();
      out.error = this.notReadyError();
      return out;
    }
    try {
      await o.signOut();
      this.world = new World();
      this.world.watched = true;
      this.world.status = o.getStatus();
      this.bump();
      return new Outcome();
    } catch (e) {
      return failed(e instanceof Error ? e : new Error(''));
    }
  }

  /** Signs back in with the kept device key. */
  async signIn(): Promise<Outcome> {
    const o = this.owner;
    if (o === null) {
      const out = new Outcome();
      out.error = this.notReadyError();
      return out;
    }
    try {
      await o.signIn();
      this.world.status = o.getStatus();
      this.bump();
      return new Outcome();
    } catch (e) {
      return failed(e instanceof Error ? e : new Error(''), true);
    }
  }

  /** Forgets local identity and device key (used after removal or when switching accounts). */
  async leave(): Promise<Outcome> {
    const o = this.owner;
    if (o === null) {
      const out = new Outcome();
      out.error = this.notReadyError();
      return out;
    }
    try {
      await o.leave();
      this.world = new World();
      this.world.watched = true;
      this.world.status = o.getStatus();
      this.bump();
      return new Outcome();
    } catch (e) {
      this.world.status = o.getStatus();
      this.bump();
      return failed(e instanceof Error ? e : new Error(''));
    }
  }

  private watch(): void {
    const o = this.owner;
    if (o === null || this.watching !== null) return;
    this.watching = o.watch((r: WatchResponse) => {
      this.world.apply(r);
      this.bump();
    });
  }

  // ---- logging in ----

  async logIn(server: string, account: string, password: string, setupCode: string): Promise<string> {
    const o = this.owner;
    if (o === null) return this.notReadyError();
    try {
      if (setupCode.trim() === '') {
        const req = new LogInRequest();
        req.relayUrl = server.trim();
        req.account = account.trim();
        req.password = password;
        await o.logIn(req);
      } else {
        const req = new SetupRequest();
        req.relayUrl = server.trim();
        req.setupCode = setupCode.trim();
        req.account = account.trim();
        req.password = password;
        await o.setup(req);
      }
      this.world.status = o.getStatus();
      this.bump();
      return '';
    } catch (e) {
      return failed(e instanceof Error ? e : new Error(''), true).error;
    }
  }

  // ---- a session ----

  events(sessionId: string, after: number, onEvent: (e: SessionEvent) => void): Streaming | null {
    const o = this.owner;
    if (o === null) return null;
    const req = new StreamSessionEventsRequest();
    req.sessionId = sessionId;
    req.afterSeq = after;
    req.follow = true;
    req.partial = true;
    req.view = EventView.EVENT_VIEW_BASIC;
    return o.streamSessionEvents(req, onEvent);
  }

  async markSeen(sessionId: string): Promise<void> {
    if (this.owner === null) return;
    const req = new MarkSessionSeenRequest();
    req.sessionId = sessionId;
    req.opened = true;
    try {
      await this.owner.markSessionSeen(req);
    } catch (e) {
      // quietly: it is said again next time
    }
  }

  private async act(f: (o: Owner) => Promise<Outcome>): Promise<Outcome> {
    const o = this.owner;
    if (o === null) {
      const out = new Outcome();
      out.error = this.notReadyError();
      return out;
    }
    try {
      return await f(o);
    } catch (e) {
      return failed(e instanceof Error ? e : new Error(''));
    }
  }

  /** The next older page of sessions. */
  loadOlder(): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const before = this.world.next;
      if (before !== null) {
        this.world.add(await o.listOlderSessions(before));
        this.bump();
      }
      return new Outcome();
    });
  }

  /** The owner's next message, by its id (SendKey). */
  send(sessionId: string, text: string, id: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new SendMessageRequest();
      req.sessionId = sessionId;
      req.text = text;
      req.clientMessageId = id;
      await o.sendMessage(req);
      return new Outcome();
    });
  }

  interrupt(sessionId: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new InterruptSessionRequest();
      req.sessionId = sessionId;
      await o.interruptSession(req);
      return new Outcome();
    });
  }

  answer(sessionId: string, questionId: string, answers: Answer[], decline: boolean): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new AnswerQuestionRequest();
      req.sessionId = sessionId;
      req.questionId = questionId;
      req.answers = answers;
      req.decline = decline;
      await o.answerQuestion(req);
      return new Outcome();
    });
  }

  /** Starts a task, by its key (SendKey): an agent on a machine, in one of its projects. */
  startTask(machineId: string, projectId: string, agent: string, prompt: string, key: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new StartSessionRequest();
      req.machineId = machineId;
      const s = new SessionStart();
      s.idempotencyKey = key;
      s.projectId = projectId;
      s.agent = agent;
      s.prompt = prompt;
      req.session = s;
      const r = await o.startSession(req);
      const out = new Outcome();
      if (r.session !== null) {
        out.sessionId = r.session.sessionId;
        this.world.sessions.set(r.session.sessionId, r.session);
        this.bump();
      }
      return out;
    });
  }

  // ---- a personal agent's conversation ----

  openDirectRoom(clientId: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new OpenDirectRoomRequest();
      req.clientId = clientId;
      const out = new Outcome();
      out.room = (await o.openDirectRoom(req)).room;
      return out;
    });
  }

  roomMessages(room: Room): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new ListRoomMessagesRequest();
      req.machineId = room.hostMachineId;
      req.roomId = room.roomId;
      req.limit = 200;
      const out = new Outcome();
      out.messages = (await o.listRoomMessages(req)).messages;
      return out;
    });
  }

  /** Says something in the room, or sends a message that did not reach someone again in its place (工单 #233). */
  post(room: Room, text: string, light: boolean, resendOf: string, idempotencyKey: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new PostRoomMessageRequest();
      req.machineId = room.hostMachineId;
      req.roomId = room.roomId;
      req.text = text;
      req.idempotencyKey = idempotencyKey;
      req.lightChat = light;
      req.resendOf = resendOf;
      const out = new Outcome();
      out.message = await o.postRoomMessage(req);
      return out;
    });
  }

  /** Takes back a message that reached nobody (工单 #233). */
  deleteMessage(room: Room, messageId: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new RoomMessageRef();
      req.machineId = room.hostMachineId;
      req.roomId = room.roomId;
      req.messageId = messageId;
      await o.deleteRoomMessage(req);
      return new Outcome();
    });
  }

  async account(): Promise<string> {
    if (this.owner === null) return '';
    try {
      return (await this.owner.getLogin()).account;
    } catch (e) {
      return this.world.status.account;
    }
  }
}

/** The one model of the app. */
export const model: AppModel = new AppModel();

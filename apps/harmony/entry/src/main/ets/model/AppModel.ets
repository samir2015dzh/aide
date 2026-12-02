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
  private starting: boolean = false;
  private paused: boolean = false;
  private destroyed: boolean = false;
  startFailure: string = '';

  private bump(): void {
    AppStorage.setOrCreate<number>(WORLD_KEY, (AppStorage.get<number>(WORLD_KEY) ?? 0) + 1);
  }

  /** Starts the owner role once (EntryAbility.onCreate). */
  async start(context: common.Context): Promise<void> {
    if (this.owner !== null || this.starting || this.destroyed) return;
    this.starting = true;
    try {
      const p = await HarmonyPlatform.open(context);
      const o = new Owner(p);
      await o.start();
      if (this.destroyed) {
        o.close();
        return;
      }
      this.owner = o;
      this.startFailure = '';
      const net = connection.createNetConnection();
      net.on('netAvailable', () => {
        void o.networkChanged();
      });
      net.on('netLost', () => {
        void o.networkChanged();
      });
      net.register(() => {});
      this.net = net;
      if (this.paused) o.pause();
      else this.watch();
    } catch (e) {
      this.owner = null;
      this.startFailure = t('Aide could not start on this phone: reinstall the app, or tell us what happened.',
        'Aide 没能在这台手机上启动：请重装应用，或把情况告诉我们。');
      this.bump();
    } finally {
      this.starting = false;
    }
  }

  /** In front again: the relay connection kept or redialed, the world followed again. */
  resume(): void {
    this.paused = false;
    if (this.owner === null) return;
    void this.owner.resume();
    this.watch();
  }

  /** In the background: the system suspends the app soon after, so the world is not followed. */
  pause(): void {
    this.paused = true;
    if (this.owner === null) return;
    const w = this.watching;
    this.watching = null;
    if (w !== null) w.cancel();
    this.owner.pause();
  }

  /** Ability destroyed: stops streams, owner role, and network listener. */
  close(): void {
    this.destroyed = true;
    const w = this.watching;
    this.watching = null;
    if (w !== null) w.cancel();
    const o = this.owner;
    this.owner = null;
    if (o !== null) o.close();
    const net = this.net;
    this.net = null;
    if (net !== null) net.unregister(() => {});
  }

  /** Signs out / clears local identity so the user can sign in again. */
  async leave(): Promise<void> {
    const o = this.owner;
    if (o === null) return;
    await o.leave();
    this.world = new World();
    this.world.watched = true;
    this.world.status = o.getStatus();
    this.bump();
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
    if (o === null) return this.startFailure;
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
      out.error = this.startFailure;
      return out;
    }
    try {
      return await f(o);
    } catch (e) {
      return failed(e instanceof Error ? e : new Error(''));
    }
  }

  send(sessionId: string, text: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new SendMessageRequest();
      req.sessionId = sessionId;
      req.text = text;
      req.clientMessageId = util.generateRandomUUID();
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

  /** Starts a task: an agent on a machine, in one of its projects. */
  startTask(machineId: string, projectId: string, agent: string, prompt: string): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new StartSessionRequest();
      req.machineId = machineId;
      const s = new SessionStart();
      s.idempotencyKey = util.generateRandomUUID();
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
  post(room: Room, text: string, light: boolean, resendOf: string, idempotencyKey: string = ''): Promise<Outcome> {
    return this.act(async (o: Owner) => {
      const req = new PostRoomMessageRequest();
      req.machineId = room.hostMachineId;
      req.roomId = room.roomId;
      req.text = text;
      req.idempotencyKey = idempotencyKey !== '' ? idempotencyKey : util.generateRandomUUID();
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

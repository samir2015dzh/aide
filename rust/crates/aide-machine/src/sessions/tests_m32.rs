//! A child of M3.1's tests, whose helpers it uses.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::SystemTime;

use aide_identity::ContactInfo;
use aide_proto::aide::inbox::v1::Message;
use aide_proto::aide::machine::v1::{
    CreateRoomMember, PostRoomMessageRequest, Room, RoomDelivery, RoomDeliveryState as DS, RoomMemberProblem as P,
    RoomRun,
};
use aide_proto::aide::relay::v1::Presence;

use super::*;
use crate::news::SendError;
use crate::roomcheck::{InboxReach, taking};
use crate::rooms::new_id;
use crate::roomwatch::{ROOM_MAX_BUSY, ROOM_QUIET, ROOM_SKIP_AFTER, ROOM_STALE_WAKE, ROOM_UNTAKEN};

type Post = Arc<StdMutex<HashMap<String, String>>>;

/// `roomBook().states = …`: the post office's word, from post.
fn states(n: &Machine) -> Post {
    let post: Post = Arc::default();
    let p = post.clone();
    *n.m3_2.states.lock().unwrap() = Some(Arc::new(move |ids: Vec<String>| {
        let p = p.lock().unwrap();
        let out: HashMap<String, String> =
            ids.into_iter().map(|id| (id.clone(), p.get(&id).cloned().unwrap_or_default())).collect();
        Box::pin(async move { Ok(out) })
    }));
    post
}

/// Bots c_00… with a grant here.
fn bots(n: &Machine, count: usize) -> Vec<String> {
    let ids: Vec<String> = (0..count).map(|i| format!("c_{i:02}")).collect();
    add_grants(n, ids.iter().map(|id| grant(&format!("g{id}"), id, &format!("Bot {id}"), 0)));
    ids
}

fn first_delivery(n: &Machine, room: &str) -> RoomDelivery {
    room_msgs(n, room)[0].deliveries[0].clone()
}

/// A direct room with each, "在吗" posted in it.
async fn direct_rooms(n: &Arc<Machine>, clients: &[String], light: bool) -> (Vec<Room>, Vec<RoomMessage>) {
    let (mut rooms, mut msgs) = (Vec::new(), Vec::new());
    for c in clients {
        let r = n.open_direct_room(c).unwrap();
        let m = n
            .post_room_message(PostRoomMessageRequest {
                room_id: r.room_id.clone(),
                text: "在吗".into(),
                light_chat: light,
                ..Default::default()
            })
            .await
            .unwrap();
        rooms.push(r);
        msgs.push(m);
    }
    (rooms, msgs)
}

/// TestRoomWatch (批 H): the post office's word on each copy (工单 #71),
/// the limit of bots at work at once (工单 #70), a member woken and quiet
/// two minutes told of once (工单 #70), and the replies that wait at the
/// post office for an away host listed in the status (工单 #74).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_watch() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let clients = bots(n, ROOM_MAX_BUSY + 2);
    let sent = capture(n);
    let post = states(n);
    let (rooms, msgs) = direct_rooms(n, &clients, false).await;
    assert_eq!(sent.lock().unwrap().len(), ROOM_MAX_BUSY, "woken at once");
    for (i, m) in msgs.iter().enumerate() {
        let want = if i >= ROOM_MAX_BUSY { DS::ROOM_DELIVERY_STATE_QUEUED } else { DS::ROOM_DELIVERY_STATE_SENT };
        assert_eq!(m.deliveries[0].state, want, "room {i}");
    }
    let state = |i: usize| first_delivery(n, &rooms[i].room_id);
    let sent_id = |i: usize| sent.lock().unwrap()[i].message_id.clone();

    // The post office: the first took it; the second's was refused.
    post.lock().unwrap().extend([(sent_id(0), "taken".to_string()), (sent_id(1), "refused".to_string())]);
    n.room_tick(SystemTime::now()).await;
    assert_eq!(state(0).state, DS::ROOM_DELIVERY_STATE_TAKEN);
    assert!(state(1).state == DS::ROOM_DELIVERY_STATE_REFUSED && !state(1).reason.is_empty(), "{:?}", state(1));
    // The refused one is no longer at work: the first waiting one went.
    assert_eq!(sent.lock().unwrap().len(), ROOM_MAX_BUSY + 1);
    assert_eq!(state(ROOM_MAX_BUSY).state, DS::ROOM_DELIVERY_STATE_SENT);
    assert_eq!(state(ROOM_MAX_BUSY + 1).state, DS::ROOM_DELIVERY_STATE_QUEUED);
    // An answer: the last waiting one goes.
    let m = answer(n, &clients[0], &rooms[0].room_id, &sent_id(0), "在");
    n.take_room_letter(&m, &from(&clients[0])).await;
    n.drain_rooms().await;
    assert_eq!(state(0).state, DS::ROOM_DELIVERY_STATE_REPLIED);
    assert_eq!(state(ROOM_MAX_BUSY + 1).state, DS::ROOM_DELIVERY_STATE_SENT, "the last one still waits");

    // Two minutes on: the ones still at work and not taken are told of,
    // once each; the room says so.
    let later = SystemTime::now() + ROOM_QUIET + Duration::from_secs(1);
    n.room_tick(later).await;
    assert!(state(2).reminded, "quiet two minutes, not told: {:?}", state(2));
    let r2 = room_of(n, &rooms[2].room_id);
    assert!(r2.notice.contains("两分钟") && r2.notice_at.is_set(), "the room's notice: {:?}", r2.notice);
    n.room_tick(later + Duration::from_secs(60)).await;
    assert_eq!(room_of(n, &rooms[2].room_id).notice_at, r2.notice_at, "told twice");
    assert!(!state(0).reminded, "an answered one told of");

    // A reply for a host that is away: it waits in the status until the
    // post office says it was taken.
    n.room_reply("m_host", "room_x", "s1", "claude", "w1", "做完了", "");
    let out = n.room_outbox_in_status();
    assert!(
        out.len() == 1 && out[0].room_id == "room_x" && out[0].host_machine_id == "m_host" && out[0].replies == 1,
        "{out:?}"
    );
    // Its own try goes (or is under way) first.
    wait_for("the reply handed over", || n.book().outbox.values().all(|o| o.msg.is_none())).await;
    let ids: Vec<String> = n.book().outbox.keys().cloned().collect();
    post.lock().unwrap().extend(ids.iter().map(|id| (id.clone(), "waiting".to_string())));
    n.room_tick(SystemTime::now()).await;
    assert_eq!(n.room_outbox_in_status().len(), 1, "gone while it waits");
    post.lock().unwrap().extend(ids.iter().map(|id| (id.clone(), "handled".to_string())));
    n.room_tick(SystemTime::now()).await;
    assert!(n.room_outbox_in_status().is_empty(), "still waiting once taken");
}

/// 工单 #168: letters to agents that never take them hold no place once a
/// day at the post office has said they may not arrive (工单 #160).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_untaken_holds_no_place() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let clients = bots(n, ROOM_MAX_BUSY + 2);
    let sent = capture(n);
    *n.m3_2.states.lock().unwrap() = Some(Arc::new(|ids: Vec<String>| {
        let out = ids.into_iter().map(|id| (id, "waiting".to_string())).collect(); // none ever taken
        Box::pin(async move { Ok(out) })
    }));
    let (rooms, _) = direct_rooms(n, &clients, false).await;
    let state = |i: usize| first_delivery(n, &rooms[i].room_id);
    assert_eq!(sent.lock().unwrap().len(), ROOM_MAX_BUSY);
    assert_eq!(state(ROOM_MAX_BUSY).state, DS::ROOM_DELIVERY_STATE_QUEUED);
    // An hour on, nothing changes: they may still come.
    n.room_tick(SystemTime::now() + Duration::from_secs(3600)).await;
    assert_eq!(sent.lock().unwrap().len(), ROOM_MAX_BUSY, "woken an hour on");
    // A day on, the first ones may not arrive: they hold no place, and the
    // two waiting go.
    n.room_tick(SystemTime::now() + ROOM_UNTAKEN + Duration::from_secs(60)).await;
    assert!(state(0).untaken, "{:?}", state(0));
    assert_eq!(sent.lock().unwrap().len(), ROOM_MAX_BUSY + 2);
    assert_eq!(state(ROOM_MAX_BUSY).state, DS::ROOM_DELIVERY_STATE_SENT);
    assert_eq!(state(ROOM_MAX_BUSY + 1).state, DS::ROOM_DELIVERY_STATE_SENT);
}

/// TestRoomUntaken (工单 #160): a message never taken from the post office
/// is told of a day on, once, that it may not arrive; expired, told again.
/// One that was taken is not told of as untaken.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_untaken() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    add_grants(n, ["c_away", "c_here"].map(|id| grant(&format!("g{id}"), id, &format!("Bot {id}"), 0)));
    let sent = capture(n);
    let post = states(n);
    let (rooms, _) = direct_rooms(n, &["c_away".to_string(), "c_here".to_string()], true).await;
    let (away, here) = (rooms[0].room_id.clone(), rooms[1].room_id.clone());
    {
        let s = sent.lock().unwrap();
        post.lock()
            .unwrap()
            .extend([(s[0].message_id.clone(), "waiting".to_string()), (s[1].message_id.clone(), "taken".to_string())]);
    }
    let t0 = SystemTime::now();
    n.room_tick(t0 + ROOM_QUIET + Duration::from_secs(1)).await;
    let d = first_delivery(n, &away);
    assert!(d.reminded && !d.untaken && d.state == DS::ROOM_DELIVERY_STATE_SENT, "two minutes on: {d:?}");

    let day = t0 + ROOM_UNTAKEN + Duration::from_secs(1);
    n.room_tick(day).await;
    let (room, d) = (room_of(n, &away), first_delivery(n, &away));
    assert!(d.untaken && d.state == DS::ROOM_DELIVERY_STATE_SENT, "a day on: {d:?}");
    assert!(room.notice.contains("Bot c_away") && room.notice.contains("一天没来取信"), "{:?}", room.notice);
    assert_eq!(crate::rooms::time_of(&room.notice_at), day);
    n.room_tick(day + Duration::from_secs(3600)).await;
    assert_eq!(room_of(n, &away).notice_at, room.notice_at, "told twice");
    let d = first_delivery(n, &here);
    assert!(!d.untaken && d.state == DS::ROOM_DELIVERY_STATE_TAKEN, "a taken one a day on: {d:?}");

    // The post office let it expire: failed, and the owner told so.
    let first = sent.lock().unwrap()[0].message_id.clone();
    post.lock().unwrap().insert(first, "expired".into());
    let month = t0 + 31 * ROOM_UNTAKEN;
    n.room_tick(month).await;
    let (room, d) = (room_of(n, &away), first_delivery(n, &away));
    assert!(d.state == DS::ROOM_DELIVERY_STATE_FAILED && !d.reason.is_empty(), "expired: {d:?}");
    assert!(room.notice.contains("过期") && crate::rooms::time_of(&room.notice_at) == month, "{:?}", room.notice);
    assert_ne!(room.run, RoomRun::ROOM_RUN_RUNNING, "the room still waits on an expired message");
}

impl Table {
    fn last(&self) -> RoomMessage {
        self.msgs().last().cloned().unwrap()
    }
}

/// A room's file is on disk, whole, before it is renamed into place.
#[test]
fn a_room_file_is_synced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rooms/room_x.json");
    crate::rooms::write_file(&path, b"words").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"words");
    assert!(crate::rooms::SYNCED.lock().unwrap().contains(&(path, 5)));
}

/// The post office is asked of a letter at each look while it is young, then
/// once a minute, and at each look again once a new one waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_letter_is_asked_of_less() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let clients = bots(n, 2);
    let _sent = capture(n);
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    *n.m3_2.states.lock().unwrap() = Some(Arc::new(move |ids: Vec<String>| {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let out = ids.into_iter().map(|id| (id, "waiting".to_string())).collect();
        Box::pin(async move { Ok(out) })
    }));
    let looks = async |from: SystemTime| {
        asked.store(0, std::sync::atomic::Ordering::Relaxed);
        for i in 0..24 {
            n.room_tick(from + Duration::from_secs(5 * i)).await;
        }
        asked.load(std::sync::atomic::Ordering::Relaxed)
    };
    direct_rooms(n, &clients[..1], false).await;
    assert_eq!(looks(SystemTime::now()).await, 24, "two minutes of a young letter");
    assert_eq!(looks(SystemTime::now() + Duration::from_secs(3600)).await, 2, "two minutes, an hour on");
    direct_rooms(n, &clients[1..], false).await;
    assert_eq!(looks(SystemTime::now()).await, 24, "a new letter beside the old one");
}

/// TestRoomTableSkip (工单 #159, skip): a member silent ROOM_SKIP_AFTER is
/// skipped and the table goes on; with nobody left, the last to speak
/// wraps up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_table_skip() {
    let x = table(6, &["Muse", "Grok Bot", "Echo"]);
    let n = &x.h.n;
    x.post("评一下这个方案").await;
    // Not yet: nothing happens before ROOM_SKIP_AFTER.
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER - Duration::from_secs(10)).await;
    assert!(x.woken("c_grok").is_empty(), "skipped too soon");
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER + Duration::from_secs(1)).await;
    let ms = x.msgs();
    let d = &ms[0].deliveries[0];
    assert!(d.state == DS::ROOM_DELIVERY_STATE_SKIPPED && d.reason.contains("Muse 超时未回复（等了 3 分"), "{d:?}");
    let l = ms.last().unwrap();
    assert!(
        l.system && l.text.contains("Muse 超时未回复（等了 3 分") && l.text.contains("交给 Grok Bot 接力"),
        "{l:?}"
    );
    let g = x.woken("c_grok");
    assert!(g.len() == 1 && g[0].text.contains("所有者在 Aide 的房间「评审」里说：\n\n评一下这个方案"), "{g:?}");
    assert_eq!(x.run(), RoomRun::ROOM_RUN_RUNNING);
    // Muse comes back late: kept, hands nothing on, stays skipped.
    x.answer("c_muse", "@Echo 我来晚了").await;
    let l = x.last();
    assert!(l.late && l.deliveries.is_empty() && x.woken("c_echo").is_empty(), "a late answer: {l:?}");
    assert_eq!(x.msgs()[0].deliveries[0].state, DS::ROOM_DELIVERY_STATE_SKIPPED);
    // Grok answers: the table goes on, the next in order after it.
    x.answer("c_grok", "同意，风险在迁移").await;
    assert_eq!(x.woken("c_echo").len(), 1, "the table did not go on after the skip");
    // Echo silent too: Grok's word goes to Muse.
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER + Duration::from_secs(1)).await;
    assert_eq!(x.woken("c_muse").len(), 2, "Echo skipped, Muse not woken");
    // Muse silent again: nobody left. Grok, the last to speak, wraps up.
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER + Duration::from_secs(1)).await;
    let call = x.last();
    assert!(call.system && call.text.contains("没有别的成员能接力，请 Grok Bot 汇总共识收口"), "{call:?}");
    assert_eq!(x.woken("c_grok").len(), 2);
    let l = x.woken("c_grok")[1].text.clone();
    assert!(l.contains("没有别的成员能接力了，还没有人以 [FINAL] 收口") && l.contains("回复以 [FINAL] 开头"), "{l}");
    // Its answer is the room's result, [FINAL] or not.
    x.answer("c_grok", "结论：方案可行，先做迁移演练").await;
    let f = x.last();
    assert!(f.r#final && f.final_sha256.len() == 64 && x.run() != RoomRun::ROOM_RUN_RUNNING, "not sealed: {f:?}");
}

/// TestRoomTableWrapUp (工单 #159 第 3 条): at the round limit the last to
/// speak is asked to wrap up; asked and silent, the next in order; with
/// nobody left, the table stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_table_wrap_up() {
    let x = table(2, &["Muse", "Grok Bot"]);
    let n = &x.h.n;
    x.post("评一下这个方案").await;
    x.answer("c_muse", "第一轮看法").await;
    x.answer("c_grok", "第二轮看法").await;
    assert_eq!(x.woken("c_muse").len(), 2, "round 2 not handed on");
    x.answer("c_muse", "第三次发言，到上限了").await;
    let call = x.last();
    assert!(
        call.system
            && call.text.contains("到达轮次上限（2 轮），还没有人以 [FINAL] 收口：请 Muse 汇总共识收口")
            && call.deliveries.len() == 1
            && call.deliveries[0].bot_key == "c:c_muse",
        "the call to wrap up: {call:?}"
    );
    let letter = x.woken("c_muse")[2].text.clone();
    assert!(
        letter.contains("自主圆桌到了轮次上限（2 轮），还没有人以 [FINAL] 收口")
            && letter.contains("第三次发言，到上限了")
            && !letter.contains("房间成员："),
        "its letter: {letter}"
    );
    assert_eq!(x.run(), RoomRun::ROOM_RUN_RUNNING, "waiting for the wrap-up");
    x.answer("c_muse", "[FINAL] 共识：可行，先演练迁移").await;
    let f = x.last();
    let r = room_of(n, &x.room.room_id);
    assert!(
        f.r#final
            && f.in_reply_to == call.message_id
            && r.run == RoomRun::ROOM_RUN_STOPPED_LIMIT
            && r.notice.contains("Muse 交出了共识结果"),
        "sealed: {f:?}, {:?} {:?}",
        r.run,
        r.notice
    );

    // Again, Muse silent when asked to wrap up: Grok is asked; Grok silent:
    // nobody is left, the table stops.
    x.post("再评一次").await;
    x.answer("c_muse", "一").await;
    x.answer("c_grok", "二").await;
    x.answer("c_muse", "三").await;
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER + Duration::from_secs(1)).await;
    let l = x.last();
    assert!(l.system && l.text.contains("Muse 超时未回复") && l.text.contains("改请 Grok Bot 汇总共识收口"), "{l:?}");
    let g = x.woken("c_grok");
    assert!(g.last().unwrap().text.contains("原本请来收口的 Muse 超时未回复"), "{}", g.last().unwrap().text);
    n.room_tick(SystemTime::now() + ROOM_SKIP_AFTER + Duration::from_secs(1)).await;
    let l = x.last();
    assert!(
        l.system && l.text.contains("没有别的成员接得上，圆桌停下了") && x.run() == RoomRun::ROOM_RUN_STOPPED_LIMIT,
        "the table not stopped: {l:?}, {:?}",
        x.run()
    );
}

/// `unconfirmed`: a coding agent found here whose sign-in its check can't
/// tell.
struct Unconfirmed;

#[async_trait::async_trait]
impl aide_provider::Provider for Unconfirmed {
    fn name(&self) -> String {
        "shy".into()
    }
    async fn discover(&self, _check: aide_provider::Check) -> aide_provider::Info {
        aide_provider::Info { name: "shy".into(), available: true, login_unconfirmed: true, ..Default::default() }
    }
    async fn start(
        &self,
        spec: aide_provider::StartSpec,
    ) -> std::result::Result<aide_provider::Started, aide_provider::Error> {
        aide_provider::fake::Provider.start(spec).await
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// TestCheckRoomMembers (工单 #159 第 1 条): each member picked for a room
/// is checked for real: a personal agent's grant here and what the post
/// office says of its inbox now; a coding agent of this machine's checked
/// again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_room_members() {
    let h = harness_with(Limits::default_limits(), vec![("shy", Arc::new(Unconfirmed))]);
    let n = &h.n;
    add_grants(n, ["c_ok", "c_ghost", "c_quiet", "c_stranger"].map(|id| grant(&format!("g{id}"), id, id, 0)));
    let seen = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let a = asked.clone();
    *n.m3_2.reach.lock().unwrap() = Some(Arc::new(move |id: String| {
        a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let r = match id.as_str() {
            "c_ok" => InboxReach { contact: true, registered: true, taking: true, ..Default::default() },
            // online in the roster, its inbox never set up
            "c_ghost" => InboxReach { contact: true, ..Default::default() },
            "c_quiet" => InboxReach { contact: true, registered: true, last_seen: Some(seen), ..Default::default() },
            _ => InboxReach::default(),
        };
        Box::pin(async move { Ok(r) })
    }));
    n.set_agent_paused(&aide_identity::pb::SetAgentPaused { agent: "fake".into(), paused: true, ..Default::default() })
        .unwrap();
    let here = format!("m:{}/", n.machine_id);
    let keys: Vec<String> = ["c:c_ok", "c:c_ghost", "c:c_quiet", "c:c_stranger", "c:c_nogrant"]
        .iter()
        .map(|s| s.to_string())
        .chain(["fake", "shy", "codex"].iter().map(|a| format!("{here}{a}")))
        .chain(["m:m_elsewhere/fake".to_string()])
        .collect();
    let members: Vec<CreateRoomMember> = keys
        .iter()
        .map(|k| CreateRoomMember { bot_key: k.clone(), project_id: "demo".into(), ..Default::default() })
        .collect();
    let want = [
        P::ROOM_MEMBER_PROBLEM_UNSPECIFIED,
        P::ROOM_MEMBER_PROBLEM_NO_INBOX,
        P::ROOM_MEMBER_PROBLEM_NOT_TAKING,
        P::ROOM_MEMBER_PROBLEM_NOT_CONTACT,
        P::ROOM_MEMBER_PROBLEM_NO_GRANT,
        P::ROOM_MEMBER_PROBLEM_AGENT_PAUSED,
        P::ROOM_MEMBER_PROBLEM_AGENT_UNCONFIRMED,
        P::ROOM_MEMBER_PROBLEM_AGENT_MISSING,
        P::ROOM_MEMBER_PROBLEM_AGENT_MISSING,
    ];
    let res = n.check_room_members(&members).await;
    assert_eq!(res.members.len(), keys.len());
    for (i, c) in res.members.iter().enumerate() {
        assert!(c.bot_key == keys[i] && c.problem == want[i], "{}: {:?}, want {:?}", keys[i], c.problem, want[i]);
    }
    assert_eq!(crate::rooms::time_of(&res.members[2].last_seen), seen, "when it was last there");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 4, "once for each personal agent with a grant here");
    // Resumed and checked again: it can take its turn.
    n.set_agent_paused(&aide_identity::pb::SetAgentPaused { agent: "fake".into(), ..Default::default() }).unwrap();
    let c = &n.check_room_members(&members[5..6]).await.members[0];
    assert_eq!(c.problem, P::ROOM_MEMBER_PROBLEM_UNSPECIFIED, "fake resumed");
    // The post office out of reach: said so, not taken for reachable.
    *n.m3_2.reach.lock().unwrap() = Some(Arc::new(|_| Box::pin(async { Err(crate::plain("not connected")) })));
    let c = &n.check_room_members(&members[..1]).await.members[0];
    assert_eq!(c.problem, P::ROOM_MEMBER_PROBLEM_RELAY_UNREACHABLE);
}

/// TestTaking (工单 #159 第 1 条): whether something takes a personal
/// agent's letters now, as its inbox's registration says it takes them.
#[test]
fn taking_by_registration() {
    let online = Presence { online: true, ..Default::default() };
    let recent = Presence { recent: true, ..Default::default() };
    let gone = Presence::default();
    let key = aide_identity::SoftwareKey::generate();
    for (kind, takes, p, woken, want) in [
        ("cli", "poll", Some(&online), false, false),
        ("cli", "poll", Some(&gone), true, true), // its doorbell wakes it
        ("cli", "webhook", Some(&gone), false, true),
        ("cli", "wait", Some(&online), false, true),
        ("cli", "wait", Some(&gone), false, false),
        ("cli", "hook", Some(&recent), false, true),
        ("mcp", "poll", Some(&recent), false, true), // an MCP connection checks with its calls
        ("mcp", "poll", Some(&gone), false, false),
        ("mcp", "poll", None, false, false),
    ] {
        let info = ContactInfo {
            inbox: "c_x".into(),
            name: String::new(),
            kind: kind.into(),
            key: aide_identity::Signer::public(&key),
            inbox_key: Vec::new(),
            takes_messages: takes.into(),
            tier: String::new(),
            category: String::new(),
            category_machine_id: String::new(),
        };
        assert_eq!(taking(&info, p, woken), want, "{kind} {takes} {p:?} woken={woken}");
    }
}

/// 工单 #239 R-01: copies taken and never settled held their place forever;
/// one taken a day ago and not answered holds no place.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r01_taken_copies_age_out() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let clients = bots(n, 5);
    let _sent = capture(n);
    *n.m3_2.states.lock().unwrap() = Some(Arc::new(|ids: Vec<String>| {
        let out = ids.into_iter().map(|id| (id, "taken".to_string())).collect();
        Box::pin(async move { Ok(out) })
    }));
    let say = |room: String, text: &'static str| async move {
        n.post_room_message(PostRoomMessageRequest { room_id: room, text: text.into(), ..Default::default() })
            .await
            .unwrap()
    };
    for c in &clients[..4] {
        let r = n.open_direct_room(c).unwrap();
        say(r.room_id.clone(), "A").await;
        say(r.room_id.clone(), "B").await;
        n.room_tick(SystemTime::now()).await; // the agent took both
        for text in ["about A", "about B"] {
            let m = Message {
                message_id: new_id("msg_"),
                to: addr(&n.machine_id, &r.room_id),
                text: text.into(),
                ..Default::default()
            };
            assert_eq!(n.take_room_letter(&m, &from(c)).await, "handled");
        }
    }
    let r = n.open_direct_room(&clients[4]).unwrap();
    let m = say(r.room_id.clone(), "在吗").await;
    assert_eq!(m.deliveries[0].state, DS::ROOM_DELIVERY_STATE_QUEUED, "eight at work, a ninth");
    n.room_tick(SystemTime::now() + 20 * ROOM_UNTAKEN).await;
    assert_eq!(first_delivery(n, &r.room_id).state, DS::ROOM_DELIVERY_STATE_SENT, "twenty days on, still waiting");
}

/// 工单 #239 R-04: a reply for a room's host that could not be sent while
/// the relay was away waits, and goes once the relay is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r04_room_reply_waits_for_the_relay() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let up = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sent: Sent = Arc::default();
    {
        let (up2, sent2) = (up.clone(), sent.clone());
        let (up, tries, sent) = (up.clone(), tries.clone(), sent.clone());
        *n.m3_1.send.lock().unwrap() = Some(Arc::new(move |m: Message| {
            tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let ok = up.load(std::sync::atomic::Ordering::SeqCst);
            if ok {
                sent.lock().unwrap().push(m);
            }
            Box::pin(async move { if ok { Ok(()) } else { Err(SendError::NotConnected) } })
        }));
        *n.m3_2.states.lock().unwrap() = Some(Arc::new(move |ids: Vec<String>| {
            let r = if up2.load(std::sync::atomic::Ordering::SeqCst) {
                let s = sent2.lock().unwrap();
                Ok(ids
                    .into_iter()
                    .map(|id| {
                        let st = if s.iter().any(|m| m.message_id == id) { "waiting" } else { "unknown" };
                        (id, st.to_string())
                    })
                    .collect())
            } else {
                Err(crate::plain("not connected"))
            };
            Box::pin(async move { r })
        }));
    }
    n.room_reply("m_host", "room_x", "s1", "fake", "w1", "做完了", "");
    wait_for("a try", || tries.load(std::sync::atomic::Ordering::SeqCst) > 0).await;
    wait_for("the try over", || n.book().outbox.values().all(|o| !o.sending)).await;
    n.room_tick(SystemTime::now()).await; // still away
    up.store(true, std::sync::atomic::Ordering::SeqCst);
    n.room_tick(SystemTime::now()).await;
    {
        let s = sent.lock().unwrap();
        assert!(s.len() == 1 && s[0].room_reply.wake_id == "w1", "relay back: {} sent", s.len());
    }
    let out = n.room_outbox_in_status();
    assert!(out.len() == 1 && out[0].room_id == "room_x", "it waits for its host: {out:?}");
    n.room_tick(SystemTime::now()).await;
    assert_eq!(sent.lock().unwrap().len(), 1, "sent again");
}

/// 工单 #239 R-02: a leftover wake a session here is said to be at work on
/// keeps none held behind it waiting for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r02_leftover_wake_let_go() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let (r, key) = coding_room(n, "room_01r02b");
    post(n, &r.room_id, "say 一", &[&key]).await;
    wait_room(n, &r.room_id, &key, "一").await;
    let sid = room_session(n, &r.room_id, &key);
    wait_status(n, &sid, SessionStatus::SESSION_STATUS_IDLE).await;
    n.book().links.get_mut(&sid).unwrap().push_wake("msg_leftover");
    let m = post(n, &r.room_id, "say 二", &[&key]).await;
    n.room_tick(SystemTime::now()).await; // just now at work: it may yet end
    assert_eq!(n.book().links[&sid].held.len(), 1, "held");
    n.room_tick(SystemTime::now() + ROOM_STALE_WAKE + Duration::from_secs(1)).await;
    assert_eq!(wait_room(n, &r.room_id, &key, "二").await.in_reply_to, m.message_id);
}

/// 工单 #239 (R-04 across a restart): a reply for a room's host not handed
/// to the post office yet is kept on disk, and goes after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn room_reply_kept_across_restart_239() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    *n.m3_1.send.lock().unwrap() = Some(Arc::new(|_| Box::pin(async { Err(SendError::NotConnected) })));
    n.room_reply("m_host", "room_x", "s1", "fake", "w1", "做完了", "");
    wait_for("the try over", || n.book().outbox.values().all(|o| !o.sending)).await;
    // aided restarts: the rooms are read again from disk.
    let again = reload(n);
    *n.book() = again;
    let sent = capture(n);
    *n.m3_2.states.lock().unwrap() = Some(Arc::new(|_| Box::pin(async { Ok(HashMap::new()) })));
    let out = n.room_outbox_in_status();
    assert!(out.len() == 1 && out[0].room_id == "room_x", "after a restart: {out:?}");
    n.room_tick(SystemTime::now()).await;
    let s = sent.lock().unwrap();
    assert!(s.len() == 1 && s[0].room_reply.wake_id == "w1" && s[0].text == "做完了", "sent after the restart: {s:?}");
}

/// What the coding agent is given of a message, and the
/// checks of one.
#[test]
fn letter_text_and_checks() {
    let mut m = Message {
        message_id: "msg_01abc".into(),
        from: addr("c_bot", "conv"),
        to: addr("m_here", "s_1"),
        text: "do it".into(),
        ..Default::default()
    };
    assert_eq!(crate::letters::letter_text(&m, "Bot", true), "do it");
    let t = crate::letters::letter_text(&m, "Bot", false);
    assert!(
        t.starts_with("[Aide] A message from Bot (c_bot/conv), another agent of your owner.")
            && t.ends_with("\n\ndo it"),
        "{t}"
    );
    m.in_reply_to = "msg_q".into();
    m.subject = "Re".into();
    let t = crate::letters::letter_text(&m, "", false);
    assert!(
        t.starts_with("[Aide] c_bot (c_bot/conv), another agent of your owner, answers your message msg_q.")
            && t.contains("\n\nSubject: Re\n\n"),
        "{t}"
    );
    let check = |m: &Message, session: &str| {
        crate::letters::check_letter("m_here", m, "c_bot", session).map_err(|e| crate::text(&e))
    };
    assert!(check(&m, "").is_ok());
    assert!(check(&m, "s_2").unwrap_err().contains("not addressed"));
    let mut x = m.clone();
    x.message_id = "m1".into();
    assert!(check(&x, "").unwrap_err().contains("an id"));
    let mut x = m.clone();
    x.text = "  ".into();
    assert!(check(&x, "").unwrap_err().contains("empty"));
    assert!(crate::letters::check_letter("m_here", &m, "c_other", "").is_err());
}

/// DeliverMessage: an agent's signed message reaches the session, as its
/// sender's, once; a second time it is refused; one not signed by the
/// agent is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deliver_message() {
    let h = harness(Limits::default_limits());
    let n = &h.n;
    let id = h.start("say first").await;
    h.wait(&id, SessionStatus::SESSION_STATUS_IDLE).await;
    let key = aide_identity::SoftwareKey::generate();
    let mut g = grant("g_bot", "c_bot", "Bot", 0);
    g.client_public_key = aide_identity::marshal_public_key(&aide_identity::Signer::public(&key));
    g.project_ids = vec!["*".into()];
    g.agents = vec!["*".into()];
    g.task_visibility = aide_identity::pb::TaskVisibility::TASK_VISIBILITY_ALL.into();
    add_grants(n, [g.clone()]);
    let p = Principal::client("c_bot", g);
    let m = Message {
        message_id: new_id("msg_"),
        from: addr("c_bot", ""),
        to: addr(&n.machine_id, &id),
        text: "say 收到".into(),
        ..Default::default()
    };
    let req = |m: &Message, k: &aide_identity::SoftwareKey| aide_proto::aide::session::v1::DeliverMessageRequest {
        message: MessageField::some(aide_identity::sign(m, k).unwrap()),
        session_id: id.clone(),
        ..Default::default()
    };
    let res = n.rpc_deliver_message(p.clone(), req(&m, &key)).await.unwrap();
    assert_eq!(res.session.session_id, id);
    wait_for("the message in the session", || {
        h.events(&id).iter().any(|e| matches!(&e.kind, Some(Kind::MessageReceived(r)) if r.message_id == m.message_id && r.from_name == "Bot"))
    })
    .await;
    let e = n.rpc_deliver_message(p.clone(), req(&m, &key)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::AlreadyExists);
    let other = aide_identity::SoftwareKey::generate();
    let mut m2 = m.clone();
    m2.message_id = new_id("msg_");
    let e = n.rpc_deliver_message(p, req(&m2, &other)).await.unwrap_err();
    assert_eq!(e.code, ErrorCode::InvalidArgument, "{e:?}");
}

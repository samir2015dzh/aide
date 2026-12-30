use aide_e2e::*;
use mv1::Room;

/// 工单 #202 E2E: a personal agent's conversations, through the owner daemon
/// as the desktop and the phone reach them. Each is told apart by its own
/// title (the owner's first message in it), not the agent's name they share;
/// its page opens on the one with news last, which an archived one never is;
/// archived, it stays listed as archived and is deleted for good from there
/// (工单 #199).
pub fn TestDirectConversationsTitleArchive202(t: &T) {
    let w = OwnerMac::fake(t);
    let app = w.app();
    w.add_agent("Hermes", None);
    let client_id = w.client_id("Hermes");
    let open = || {
        let req = lv1::OpenDirectRoomRequest { client_id: client_id.clone(), ..Default::default() };
        app.open_direct_room(req).map(|r| r.room.into_option())
    };
    let mut first = Room::default();
    eventually(t, secs(30), "Hermes's conversation", || {
        let r = open().ok().flatten();
        first = r.clone().unwrap_or_default();
        r.is_some()
    });
    let post = |r: &Room, text: &str| {
        let req = lv1::PostRoomMessageRequest {
            machine_id: r.host_machine_id.clone(),
            room_id: r.room_id.clone(),
            text: text.into(),
            idempotency_key: format!("{}{text}", r.room_id),
            ..Default::default()
        };
        app.post_room_message(req).or_fatal(t, format_args!("post {text}"));
    };
    // The conversation of the id, as listed.
    let listed = |id: &str| {
        let l = app.list_rooms(Default::default()).or_fatal(t, "list rooms").rooms;
        l.into_iter().find(|r| r.direct && !r.shadow && r.room_id == id)
    };
    let titled = |id: &str, title: &str| {
        let r = listed(id);
        if !r.as_ref().is_some_and(|r| r.title == title) {
            fatal!(t, "the conversation {title} listed as {r:?}");
        }
        r.unwrap()
    };
    let opens_on = |want: &Room, when: &str| {
        let got = open().or_fatal(t, "open the conversation").unwrap_or_default().room_id;
        if got != want.room_id {
            fatal!(t, "{when}, opens on {got}, want {}", want.room_id);
        }
    };

    post(&first, "查一下明天的航班");
    // News a second later: rooms are told apart in time to the second.
    std::thread::sleep(millis(1100));
    let hermes =
        mv1::CreateRoomMember { bot_key: format!("c:{client_id}"), name: "Hermes".into(), ..Default::default() };
    let req = lv1::CreateRoomRequest { name: "Hermes".into(), members: vec![hermes], ..Default::default() };
    let second = app.create_room(req).or_fatal(t, "a second conversation");
    post(&second, "写周报的提纲");
    titled(&first.room_id, "查一下明天的航班");
    titled(&second.room_id, "写周报的提纲");
    opens_on(&second, "with news in the second last");

    let archive =
        mv1::UpdateRoomRequest { room_id: second.room_id.clone(), archived: Some(true), ..Default::default() };
    let machine_id = second.host_machine_id.clone();
    let req = lv1::UpdateRoomRequest { machine_id, room: archive.into(), ..Default::default() };
    let r = app.update_room(req);
    if !r.as_ref().is_ok_and(|r| r.archived) {
        fatal!(t, "archive: {r:?}");
    }
    opens_on(&first, "the second archived");
    let r = titled(&second.room_id, "写周报的提纲");
    if !r.archived {
        fatal!(t, "archived, listed as {r:?}");
    }

    let (machine_id, room_id) = (second.host_machine_id.clone(), second.room_id.clone());
    app.delete_room(lv1::RoomRef { machine_id, room_id, ..Default::default() }).or_fatal(t, "delete it");
    if let Some(r) = listed(&second.room_id) {
        fatal!(t, "deleted, still listed: {r:?}");
    }
    if app.room_messages(&second.host_machine_id, &second.room_id).is_ok() {
        fatal!(t, "deleted, its messages are still read");
    }
    opens_on(&first, "after the delete");
}

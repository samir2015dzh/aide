use aide_e2e::*;

use super::dsh_sessions::{desktop_host, desktop_world};

/// 工单 #317, end to end with real binaries and the real plugin: the DSH
/// sessions Aide makes don't pile up in DSH Desktop's list.
///
/// ① One an agent (Muse) dispatched ends; it stays, its receipt taken, until
/// Muse acknowledges that receipt; then it leaves the lists of Aide and of
/// DSH Desktop, archived, and opens from the archive with what was said.
///
/// ② One DSH made whose start then failed never gets a message: it is
/// deleted, disk and sidebar, once DSH Desktop was started again.
///
/// ③ The owner's own stay as they are: made in DSH Desktop, used or blank,
/// and one the owner started from Aide.
pub fn TestDSHSessionsTidied317(t: &T) {
    // Offered as Aide finds it, and no more by DSH Desktop itself.
    let gone = r#"["magpie","gone"]"#;
    let (w, home, host) = desktop_world(t, gone, "Gone", &["AIDE_DSH_ARCHIVE_AFTER=1s"]);
    let grant = lv1::GrantSpec { agents: strings(&["deepseek"]), ..Default::default() };
    let muse = w.add_agent("Muse", Some(grant));
    let cli = |args: &[&str]| w.cli_as(&muse, MINUTE, args);
    let start = |args: &[&str]| {
        let how = ["session", "start", "--project", "demo", "--agent", "deepseek", "-o", "json"];
        let r = w.cli_as(&muse, MINUTE, &concat(&how, args));
        let s = SessionJson::first(&r.stdout);
        if s.session_id.is_empty() {
            fatal!(t, "start: {r:?}");
        }
        s.session_id
    };
    let get = |id: &str| SessionJson::first(&cli(&["session", "get", id, "-o", "json"]).stdout);
    let within = secs(10);

    // The owner's: one in use and a blank one made in DSH Desktop, one started from Aide.
    let made = || {
        host.ask(t, json!({"create": w.repo}));
        text(&host.next(t, "a session of the owner's", |m| !m["created"].is_null())["created"]).to_string()
    };
    let (used, blank) = (made(), made());
    host.ask(t, json!({"type": {"sessionId": used, "text": "mine"}}));
    let mine =
        sv1::StartSessionRequest { title: "The owner's".into(), ..in_project("demo", "deepseek", "from the app") };
    let mine = w.app().start(&w.machine_id, mine).or_fatal(t, "the owner's session").session_id;

    // ①
    let id = start(&["--title", "Dispatched", "--prompt", "do it"]);
    let mut dsh = String::new();
    eventually(t, MINUTE, "the dispatched session done", || {
        let s = get(&id);
        dsh = s.agent_session_id;
        s.status == "idle" && !dsh.is_empty()
    });
    let mut receipt = String::new();
    eventually(t, MINUTE, "its receipt in Muse's inbox", || {
        let doc = cli(&["message", "list", "-o", "json"]).json();
        let done = |m: &&Value| m["news"]["session_id"] == id.as_str() && m["news"]["kind"] == "turn_done";
        receipt = list(&doc["messages"]).iter().rfind(done).map(|m| text(&m["id"]).into()).unwrap_or_default();
        !receipt.is_empty()
    });
    std::thread::sleep(secs(35)); // past aided's next look (every 30 s)
    let s = get(&id);
    if s.status != "idle" {
        fatal!(t, "its receipt taken, not acknowledged: {s:?}");
    }
    cli(&["message", "ack", &receipt]).must(t, "ack", 0, &[]);
    eventually(t, secs(75), "archived in Aide once acknowledged", || get(&id).status == "archived");
    let r = cli(&["session", "list", "-o", "json"]);
    if r.code != 0 || r.stdout.contains(&id) {
        fatal!(t, "still in the list: {r:?}");
    }
    cli(&["session", "list", "--archived", "-o", "json"]).must(t, "among the archived", 0, &[&id]);
    let s = get(&id);
    if !s.result.contains("you said: do it") {
        fatal!(t, "its record: {s:?}");
    }
    eventually(t, secs(45), "it archived in DSH Desktop", || {
        let mut archived = false;
        host.sidebar(t, "sidebar", within, |rows| {
            archived = rows[&dsh]["archived"] == true;
            true
        });
        archived
    });

    // ②
    let shell = start(&["--title", "Never sent", "--prompt", "lost", "--model", gone]);
    eventually(t, MINUTE, "its start failed", || get(&shell).last_failure.is_some());
    let says = |row: &Value, words: &str| list(&row["texts"]).iter().any(|s| text(s).contains(words));
    let mut left = String::new();
    host.sidebar(t, "shell left in DSH", within, |rows| {
        let mut rows = rows.as_object().into_iter().flatten();
        left = rows
            .find(|(_, r)| r["title"] == "Never sent" && !says(r, "lost"))
            .map(|(id, _)| id.clone())
            .unwrap_or_default();
        !left.is_empty()
    });
    let on_disk = |id: &str| {
        let folders = std::fs::read_dir(join(&[&home, "sessions"])).into_iter().flatten().flatten();
        folders.into_iter().any(|f| f.path().join(id).exists())
    };
    if !on_disk(&left) {
        fatal!(t, "the shell is not on DSH's disk");
    }
    host.stop();
    let host = desktop_host(t, &home);
    eventually(t, secs(75), "the shell deleted after DSH Desktop was started again", || !on_disk(&left));

    // ③, and ① again: opened from DSH's archive.
    for id in [&used, &blank, &dsh] {
        if !on_disk(id) {
            fatal!(t, "session {id} is gone from DSH's disk");
        }
        host.ask(t, json!({"open": id}));
    }
    host.sidebar(t, "owner's as they were, archived one readable, shell gone", within, |rows| {
        let open = |id: &str, archived: bool| rows[id]["open"] == true && rows[id]["archived"] == archived;
        rows[&left].is_null()
            && open(&used, false)
            && list(&rows[&used]["texts"]).contains(&json!("you said: mine"))
            && open(&blank, false)
            && list(&rows[&blank]["texts"]).is_empty()
            && open(&dsh, true)
            && says(&rows[&dsh], "you said: do it")
    });
    let s = w.app().session(&mine);
    if s.as_ref().is_none_or(|s| s.status != sv1::SessionStatus::SESSION_STATUS_IDLE) {
        fatal!(t, "the owner's session from Aide: {s:?}");
    }
}

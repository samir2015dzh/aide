//! Side chats (sidechat.rs; a child of tests_m33, for its helpers).

use aide_proto::aide::session::v1::{ListSessionsRequest, StartSideChatRequest};

use super::*;
use crate::sidechat::SIDE_NOTICE;
use crate::store::SessionRow;

const RUNNING: SessionStatus = RUNNING_S;

fn owners(lim: Limits) -> Harness {
    let mut h = harness(lim);
    h.p = Principal::owner();
    h
}

impl Harness {
    async fn ask_beside(&self, id: &str, text: &str) -> Result<Session> {
        let req = StartSideChatRequest { session_id: id.into(), text: text.into(), ..Default::default() };
        self.s().start_side_chat(&self.p, &req).await
    }

    fn beside(&self, id: &str) -> Option<String> {
        let got = self.s().get_side_chat(&self.p, id).unwrap();
        got.session.as_option().map(|s| s.session_id.clone())
    }

    /// Every session of the lists, paged and whole, and of a watch's first
    /// message.
    fn in_lists(&self) -> Vec<String> {
        let mut out = Vec::new();
        for limit in [0, 50] {
            let (ss, _) = self.s().list(&self.p, &ListSessionsRequest { limit, ..Default::default() }).unwrap();
            out.extend(ss.into_iter().map(|s| s.session_id));
        }
        out.sort();
        out.dedup();
        out
    }
}

/// A side chat has read the conversation it is beside, on a copy of it, and
/// can't write in the folder it shares; the session beside it hears nothing
/// of it, and no list, count or client has it.
#[tokio::test]
async fn side_chat_reads_and_changes_nothing() {
    let h = owners(Limits::default_limits());
    let main = h.start("write a.txt one\nsay done").await;
    let was = h.wait(&main, IDLE).await;
    let events = h.events(&main);
    let changes = h.n.changes().at();

    let side = h.ask_beside(&main, "forked\nwrite b.txt no\nsay because").await.unwrap();
    let id = side.session_id.clone();
    assert!(side.side_chat_of == main && side.mode == "read-only", "{side:?}");
    h.wait(&id, IDLE).await;
    assert!(h.rec.spec(1).prompt.starts_with(SIDE_NOTICE) && h.rec.spec(1).side, "{:?}", h.rec.spec(1));
    let said = messages(&h.events(&id));
    assert_eq!(said, [format!("forked: {}", was.provider_session_ref), "because".into()], "{}", h.dump(&id));
    let worktree = |id: &str| h.s().live(id).unwrap().mu.lock().unwrap().row.worktree.clone();
    let dir = worktree(&main);
    assert_eq!(worktree(&id), dir);
    assert!(Path::new(&dir).join("a.txt").exists() && !Path::new(&dir).join("b.txt").exists(), "it wrote a file");

    // The next question goes on in its own conversation.
    h.stop_process(&id).await;
    h.send(&id, "resumed\nforked").await;
    let now = h.wait(&id, IDLE).await;
    let said = messages(&h.events(&id));
    assert_eq!(said[2..], [format!("resumed: {}", now.provider_session_ref), "forked: ".into()]);
    assert_ne!(now.provider_session_ref, was.provider_session_ref);

    assert_eq!(h.s().get(&h.p, &main).unwrap(), was, "the session beside it changed");
    assert_eq!(h.events(&main), events, "its events changed");
    assert_eq!(h.n.changes().at(), changes, "the watches were told");
    assert_eq!(h.in_lists(), [main.as_str()]);
    assert_eq!(h.s().counts().values().sum::<u32>(), 1, "{:?}", h.s().counts());
    assert_eq!(h.s().get(&test_client(), &id).unwrap_err().code, ErrorCode::NotFound, "a client read it");
    let e = h.s().set_mode(&h.p, &id, "danger-full-access").await.unwrap_err();
    assert_eq!(key(&e), "side_chat", "{e:?}");
    assert_eq!(key(&h.fork(&h.p, &id, 1, "go").await.unwrap_err()), "side_chat");
    assert_eq!(key(&h.ask_beside(&id, "say x").await.unwrap_err()), "side_chat");
    // Nor is its conversation one to import from the agent's own files.
    let row = h.n.st.session(&id).unwrap().unwrap();
    assert!(h.n.st.is_side_ref(&row.agent, &row.provider_ref));
}

/// It answers while the session beside it runs a turn, which goes on, with
/// no slot left for another session; and it never waits for an answer.
#[tokio::test]
async fn side_chat_beside_a_running_turn() {
    let h = owners(Limits { max_concurrent: 1, ..Limits::default_limits() });
    let main = h.start("say begun\nhang").await;
    h.wait(&main, RUNNING).await;
    wait_for("its conversation", || !h.s().get(&h.p, &main).unwrap().provider_session_ref.is_empty()).await;
    let side = h.ask_beside(&main, "ask which|one or two|one,two\nsay two").await.unwrap().session_id;
    h.wait(&side, IDLE).await;
    let said = messages(&h.events(&side));
    assert!(said[0].starts_with("declined: ") && said[1] == "two", "{said:?}");
    let asked = h.count(&side, |e| matches!(e.kind, Some(Kind::QuestionAsked(_))));
    assert_eq!(asked, 0, "{}", h.dump(&side));
    assert_eq!(h.s().get(&h.p, &main).unwrap().status, RUNNING);
    assert_eq!(h.s().running(), 1);
}

/// Asking anew takes the earlier one's place; one whose conversation is lost
/// copies the session's again; a restart keeps it.
#[tokio::test]
async fn one_side_chat_a_session() {
    let h = owners(Limits::default_limits());
    let main = h.start("say hi").await;
    let r#ref = h.wait(&main, IDLE).await.provider_session_ref;
    assert_eq!(h.beside(&main), None);
    let first = h.ask_beside(&main, "say one").await.unwrap().session_id;
    h.wait(&first, IDLE).await;
    let second = h.ask_beside(&main, "say two").await.unwrap().session_id;
    h.wait(&second, IDLE).await;
    assert_eq!(h.beside(&main), Some(second.clone()));
    assert!(h.n.st.session(&first).unwrap().is_none(), "the first one stays");
    assert!(h.n.st.deleted_sessions().unwrap().is_empty(), "the watches are told of it");

    h.stop_process(&second).await;
    h.send(&second, "resume-start-reject\nforked").await;
    h.wait(&second, IDLE).await;
    assert_eq!(h.last_turn(&second).result, format!("forked: {}", r#ref), "{}", h.dump(&second));
}

/// It goes with the session it is beside: archived, or deleted, at work or
/// not.
#[tokio::test]
async fn side_chat_goes_with_its_session() {
    let h = owners(Limits::default_limits());
    for delete in [false, true] {
        let main = h.start("write a.txt one").await;
        h.wait(&main, IDLE).await;
        let side = h.ask_beside(&main, "hang").await.unwrap().session_id;
        h.wait(&side, RUNNING).await;
        if delete {
            h.s().delete(&h.p, &main).await.unwrap();
        } else {
            h.s().archive(&h.p, &main).await.unwrap();
            assert_eq!(h.beside(&main), None);
            assert_eq!(key(&h.ask_beside(&main, "say x").await.unwrap_err()), "session_archived");
        }
        assert!(h.s().live(&side).is_none() && h.n.st.session(&side).unwrap().is_none(), "delete {delete}");
        assert!(h.events(&side).is_empty(), "its events stay");
        assert!(!h.s().ws_exists(&main), "its worktree stays, delete {delete}");
    }
    assert_eq!(h.s().busy(), 0);
}

/// After a restart the side chat of a session there is there; one whose
/// session went meanwhile is gone.
#[tokio::test]
async fn lone_side_chats_are_forgotten() {
    let h = owners(Limits::default_limits());
    let row = |id: &str, side_of: &str| SessionRow { id: id.into(), side_of: side_of.into(), ..Default::default() };
    let mut rows = vec![row("s_a", ""), row("s_b", "s_a"), row("s_c", "s_gone")];
    h.s().forget_lone_side_chats(&mut rows).unwrap();
    assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["s_a", "s_b"]);
}

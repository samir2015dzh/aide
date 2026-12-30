use aide_e2e::*;
use sha2::{Digest, Sha256};

/// What a phone asks of the relay itself is refused when it is too large,
/// with a reason the apps have words for, once in the relay's log however
/// often it is asked, and everything goes on after it (工单 #309); what it
/// says to a machine is not the relay's to measure: a message with as many
/// bytes of attachments as a machine takes goes through whole, and comes back
/// so.
pub fn TestRelayLimits(t: &T) {
    let w = OwnerMac::fake(t);
    let st = w.app().status(t);
    let phone = Phone::join(&w, &st.relay_url, &t.temp_dir(), "test-iphone", "ios");
    let save = |bytes: usize| {
        let persona = iv1::Persona {
            name: "Reviewer".into(),
            icon: "star".into(),
            color: "#336699".into(),
            machine_id: st.local_machine_id.clone(),
            project_id: "demo".into(),
            agent: "claude".into(),
            role_prompt: "Read it all. ".repeat(bytes / 13),
            ..Default::default()
        };
        phone.app.save_persona(lv1::SavePersonaRequest { persona: persona.into(), ..Default::default() })
    };
    for _ in 0..3 {
        let r = save(5 << 20);
        let too_big = |e: &ConnectError| {
            e.code == ErrorCode::ResourceExhausted && aide_peer::reason::of(e) == aide_peer::limits::REASON_TOO_BIG
        };
        if !r.as_ref().is_err_and(too_big) {
            fatal!(t, "5 MiB of instructions: {r:?}");
        }
    }
    let n = w.relay().output().matches("its request is too large").count();
    if n != 1 {
        fatal!(t, "the relay logged it {n} times");
    }
    save(100 << 10).or_fatal(t, "100 KB of instructions");

    let mut data = vec![0; 31 << 20];
    getrandom::fill(&mut data).or_fatal(t, "random bytes");
    let sum: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    let file = sv1::Attachment { name: "recording.bin".into(), data: data.clone(), ..Default::default() };
    let req = sv1::StartSessionRequest { attachments: vec![file], ..in_project("demo", "claude", "say got it") };
    let mut session_id = String::new();
    let took = timed(|| {
        let s = phone.app.start(&st.local_machine_id, req).or_fatal(t, "31 MiB of attachments");
        session_id = s.session_id;
    });
    t.log(format_args!("31 MiB of attachments through the relay in {took:.1?}"));
    let mut saved = None;
    eventually(t, MINUTE, "the message with its file", || {
        saved = phone.app.session_events(&session_id).into_iter().find_map(|e| match e.kind {
            Some(EventKind::UserMessage(m)) if m.attachments.len() == 1 => Some(m.attachments[0].clone()),
            _ => None,
        });
        saved.is_some()
    });
    let saved = saved.unwrap();
    if saved.sha256 != sum {
        fatal!(t, "the file came as {}", saved.sha256);
    }
    let kept = std::fs::read(&saved.path).or_fatal(t, "the file kept");
    if kept != data {
        fatal!(t, "the file kept: {} bytes", kept.len());
    }
    // And back whole, in one answer.
    let req = sv1::ReadAttachmentRequest { session_id, sha256: saved.sha256, ..Default::default() };
    let back = phone.app.read_attachment(req).or_fatal(t, "read the file back").data;
    if back != data {
        fatal!(t, "the file read back: {} bytes", back.len());
    }
    if w.relay().output().contains("dropped=") {
        t.fatal("the relay dropped a connection");
    }
}

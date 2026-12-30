use aide_e2e::*;

/// A personal agent names a session with --title, or the session is titled
/// by its prompt's first line. The owner's app and `session list` show the
/// same titles, also after a restart.
pub fn TestSessionTitles(t: &T) {
    let w = OwnerMac::fake(t);
    let started = [
        ("登录修复", &["--title", "登录修复", "--prompt", "say hi"][..]),
        ("say 修复 Safari 下登录按钮没反应", &["--prompt", "say 修复 Safari 下登录按钮没反应\nsay done"]),
    ]
    .map(|(title, args)| {
        let (s, r) = w.start_session(MINUTE, args);
        if r.code != 0 || s.title != title {
            fatal!(t, "start {args:?}: title {:?}, want {title:?}\n{r:?}", s.title);
        }
        (s.session_id, title)
    });
    let check = |when: &str| {
        let list = w.cli(secs(30), &["session", "list", "-o", "json"]).json();
        for (id, title) in &started {
            let owner = w.app_session(id).map(|s| s.title);
            let listed = list["sessions"].as_array().and_then(|l| l.iter().find(|s| s["session_id"] == id.as_str()));
            if owner.as_deref() != Some(title) || listed.is_none_or(|s| s["title"] != *title) {
                fatal!(t, "{when}: owner shows {owner:?}, session list {listed:?}; want {title:?}");
            }
        }
    };
    check("started");
    w.restart_owner(false);
    check("after restart");
}

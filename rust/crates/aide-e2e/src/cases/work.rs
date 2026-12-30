use std::time::Instant;

use aide_e2e::*;

/// docs/work-stats.md: the Mac's machine counts its sessions' work as it
/// happens, and the Mac answers QueryWork from it in process. An iPhone that
/// joins takes a copy end to end while the app is in front, answers from it
/// (today by hour, who asked which coding agent), says the Mac is followed
/// live, and tells its screen the counts moved. Work done while the app was
/// away is there as soon as it comes back to the front.
pub fn TestWorkOnIPhone(t: &T) {
    let w = OwnerMac::fake(t);
    let session = |prompt: &str| {
        let (s, r) = w.start_session(MINUTE, &["--prompt", prompt, "--wait"]);
        if s.status != "idle" {
            fatal!(t, "session: {r:?}");
        }
    };
    for i in 0..3 {
        session(&format!("say {i}"));
    }
    // Today's sessions and turns in Shanghai (UTC+8), as app counts them.
    let today = |app: &Local| {
        let shanghai = jiff::tz::TimeZone::fixed(jiff::tz::offset(8));
        let req = lv1::QueryWorkRequest {
            time_zone: "Asia/Shanghai".into(),
            first_day: jiff::Timestamp::now().to_zoned(shanghai).date().to_string(),
            days: 1,
            bucket: lv1::WorkBucket::WORK_BUCKET_HOUR.into(),
            group_by: vec![
                lv1::WorkDimension::WORK_DIMENSION_CLIENT.into(),
                lv1::WorkDimension::WORK_DIMENSION_AGENT.into(),
            ],
            ..Default::default()
        };
        let res = app.query_work(req).or_fatal(t, "query the work");
        let sessions: u32 = res.range_sessions.iter().map(|x| x.sessions).sum();
        let turns: u32 = res.range_turns.iter().map(|x| x.turns).sum();
        ((sessions, turns), res)
    };

    // The Mac: its own machine, read in process.
    let (n, res) = today(&w.app());
    if n != (3, 3) || res.sources.len() != 1 || !res.sources[0].live || res.sessions.is_empty() {
        fatal!(t, "the Mac's own: {n:?} sessions and turns, {res:?}");
    }

    // The iPhone, in front: it pulls the Mac's counts and answers from its copy.
    let relay = w.app().status(t).relay_url;
    let phone = Phone::join(&w, &relay, &t.temp_dir(), "test-iphone", "ios");
    let front = Screen::watch(t, &phone.app);
    let mut res = Default::default();
    eventually(t, MINUTE, "the Mac's work on the iPhone", || {
        let n;
        (n, res) = today(&phone.app);
        n == (3, 3) && res.sources.len() == 1 && res.sources[0].live && !res.sources[0].syncing
    });
    let grouped = |g: &lv1::WorkGroup| !g.client.is_empty() && !g.agent.is_empty() && g.machine_id.is_empty();
    if res.range_turns.len() != 1 || !grouped(&res.range_turns[0].group) {
        fatal!(t, "grouped by who asked and the agent: {:?}", res.range_turns);
    }
    eventually(t, secs(10), "the screen told the counts moved", || front.has(|s| s.work > 0));

    // Away: the Mac works on. Back in front, the iPhone catches up at once.
    drop(front);
    phone.tell("pause");
    session("say away");
    phone.tell("resume");
    let _back = Screen::watch(t, &phone.app);
    let end = Instant::now() + secs(15);
    while today(&phone.app).0 != (4, 4) {
        if Instant::now() > end {
            let (n, res) = today(&phone.app);
            fatal!(t, "not caught up: {n:?} sessions and turns, {:?}", res.sources);
        }
        std::thread::sleep(millis(10));
    }
}

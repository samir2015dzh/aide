use aide_e2e::demo::demo_world;
use aide_e2e::*;

/// Holds the download page's demo world (TestScreens, in Chinese) up for a
/// while, for screenshots of the app's pages taken by hand (工单 #270's
/// visual survey): AIDE_SURVEY_FIXTURE=<file> AIDE_SURVEY_HOLD=<seconds>. The
/// world's fixture, as the desktop specs read it, goes to that file.
pub fn TestSurveyWorld(t: &T) {
    let hold = env("AIDE_SURVEY_HOLD").and_then(|s| s.parse().ok()).unwrap_or(0);
    let Some(file) = env("AIDE_SURVEY_FIXTURE").filter(|_| hold > 0) else {
        t.skip("set AIDE_SURVEY_FIXTURE=<file> AIDE_SURVEY_HOLD=<seconds> to hold the demo world up");
    };
    let (_w, fixture) = demo_world(t, "zh");
    write(t, &file, fixture.to_string());
    t.log(format_args!("demo world up: {file}"));
    std::thread::sleep(secs(hold));
}

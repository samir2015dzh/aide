use aide_e2e::demo::demo_world;
use aide_e2e::desktop::Desktop;
use aide_e2e::*;

/// Takes the screenshots of the website's download page: the desktop app in
/// a demo world, in Chinese and in English, dark. AIDE_SCREENS_OUT=<dir> runs
/// it; the pictures land in <dir>/<lang>/.
pub fn TestScreens(t: &T) {
    let Some(out) = env("AIDE_SCREENS_OUT") else {
        t.skip("set AIDE_SCREENS_OUT=<dir> to take the download page's screenshots")
    };
    let desktop = Desktop::build(t, &[]);
    for lang in ["zh", "en"] {
        t.run(lang, |t| {
            let (_w, fixture) = demo_world(t, lang);
            let env = [format!("AIDE_SCREENS_DEMO={lang}"), format!("AIDE_SCREENS={}", join(&[&out, lang]))];
            desktop.spec(t, "screens", &fixture, &env, &[]);
        });
    }
}

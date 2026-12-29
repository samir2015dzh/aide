//! dshpresets_test.go, dshproviders_test.go and dshkeys_test.go, and the
//! DSH sessions of acp_test.go: against Go's fakeacp, and (keys) this test
//! binary started as DSH.

use std::io::{BufRead, Write};

use aide_proto::aide::session::v1::FailureKind;
use serde_json::json;

use super::*;
use crate::acp::tests::{Run, environ, fake_bin, fixture, kind, of, real, start_with, tmp};
use crate::acp::{Agent, Provider};
use crate::{Check, Event, EventKind, Model, Provider as _, StartSpec};

/// `dshDump`: part of what `dsh --profile acp --dump-config` prints
/// (0.2.2-rc.3): its permission row, and others with !!js values.
const DSH_DUMP: &str = "# == @deepseek-ai/dsh-base
- id: sandbox-policy
  name: '@deepseek-ai/dsh-sandbox-policy'
  config:
    mode: !!js process.env.DSH_PERMISSION_MODE ?? 'workspace-write'
- id: pwsh-sandbox
  name: '@deepseek-ai/dsh-pwsh-sandbox'
  disabled: !!js process.platform !== 'win32'
- id: permission
  name: '@deepseek-ai/dsh-permission-presets'
  config:
    presets:
      read-only:
        sandbox: read-only
        approval: ask
      workspace-write:
        sandbox: workspace-write
        approval: ask
        name: Workspace
      danger-full-access:
        sandbox: danger-full-access
        approval: never
        description: !!js \"'Full ' + 'access'\"
- id: shell-env
  name: '@deepseek-ai/dsh-shell-env'
";

fn parse(dump: &str, env: Option<&[String]>) -> Option<DshPresets> {
    parse_dsh_presets(dump.as_bytes(), env).unwrap()
}

fn indent(s: &str, by: &str) -> String {
    format!("{by}{}\n", s.trim_end_matches('\n').replace('\n', &format!("\n{by}")))
}

/// `desktopHome`: a DSH home whose desktop profile has patch as its patch
/// layer ("" none), and the environment naming it.
fn desktop_home(d: &tempfile::TempDir, patch: &str) -> Vec<String> {
    if !patch.is_empty() {
        let dir = d.path().join("profiles").join("desktop");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cordis.patch.yml"), patch).unwrap();
    }
    vec!["PATH=/bin".into(), format!("DSH_HOME={}", real(d))]
}

fn mode(id: &str) -> Mode {
    Mode { id: id.into(), name: id.into() }
}

fn deepseek() -> Provider {
    Provider {
        agent: Agent {
            name: "deepseek".into(),
            command: "dsh".into(),
            args: vec!["--profile".into(), "acp".into()],
            dsh_presets: true,
            ..Default::default()
        },
        binary: fake_bin(),
        ..Default::default()
    }
}

/// `TestDSHPresets`.
#[test]
fn dsh_presets() {
    let ps = parse(DSH_DUMP, None).expect("presets");
    assert!(
        ps.modes.len() == 3
            && ps.modes[0].id == "read-only"
            && ps.modes[1].name == "Workspace"
            && ps.modes[2].id == "danger-full-access"
            && ps.own == "workspace-write"
            && ps.id == "permission",
        "{ps:?}"
    );
    let b = ps.patch("read-only").unwrap();
    // The row's whole config, as composed (an expression too), with only the
    // default for new sessions changed.
    let got = yaml::parse(&b).unwrap().unwrap();
    assert!(got.kind == Kind::Sequence && got.content.len() == 1, "{b}");
    assert_eq!(got.content[0].get("id").unwrap().value, "permission", "{b}");
    let config = yaml::marshal(got.content[0].get("config").unwrap());
    let again = format!(
        "- name: '@deepseek-ai/dsh-permission-presets'\n  id: permission\n  config:\n{}",
        indent(&config, "    ")
    );
    let again = parse(&again, None).expect("again");
    assert!(again.own == "read-only" && again.modes.len() == 3 && b.contains("description: !!js"), "patch:\n{b}");
    // The desktop profile's defaultPreset is honored when the acp dump has
    // none, and ignored when not offered; without workspace-write, the
    // first preset is the default.
    let (d1, d2) = (tmp(), tmp());
    let d_env = desktop_home(&d1, "- id: permission\n  config:\n    defaultPreset: read-only\n");
    assert_eq!(parse(DSH_DUMP, Some(&d_env)).unwrap().own, "read-only", "desktop defaultPreset");
    let bad = desktop_home(&d2, "- id: permission\n  config:\n    defaultPreset: unknown-preset\n");
    assert_eq!(parse(DSH_DUMP, Some(&bad)).unwrap().own, "workspace-write", "invalid desktop defaultPreset");
    let no_ww = "- id: permission\n  name: '@deepseek-ai/dsh-permission-presets'\n  config:\n    presets:\n      read-only:\n        sandbox: read-only\n      custom-plan:\n        sandbox: read-only\n";
    assert_eq!(parse(no_ww, None).unwrap().own, "read-only", "modes[0] fallback");
    // A default already configured is replaced, not repeated.
    let ps2 = parse(
        &DSH_DUMP.replacen("    presets:\n", "    defaultPreset: danger-full-access\n    presets:\n", 1),
        Some(&d_env),
    )
    .unwrap();
    assert_eq!(ps2.own, "danger-full-access");
    let b = ps2.patch("workspace-write").unwrap();
    assert!(b.matches("defaultPreset").count() == 1 && b.contains("defaultPreset: workspace-write"), "patch:\n{b}");
    let err = ps.patch("yolo").unwrap_err();
    assert!(err.contains("available: read-only, workspace-write, danger-full-access"), "{err}");

    // No config: the plugin's own presets, and the patch sets the default
    // only.
    let ps3 = parse("- id: perm\n  name: '@deepseek-ai/dsh-permission-presets'\n", None).unwrap();
    assert!(ps3.modes.len() == 2 && ps3.modes[0].id == "workspace-write" && ps3.own == "workspace-write", "{ps3:?}");
    assert_eq!(
        ps3.patch("danger-full-access").unwrap(),
        "- config:\n    defaultPreset: danger-full-access\n  id: perm\n"
    );
    // None: a profile without the plugin, or with it disabled.
    for dump in [
        "[]\n",
        "",
        "- id: x\n  name: y\n",
        "- id: p\n  name: '@deepseek-ai/dsh-permission-presets'\n  disabled: true\n",
    ] {
        assert!(parse_dsh_presets(dump.as_bytes(), None).unwrap().is_none(), "{dump:?}");
    }
}

/// What a session ran: its ref event, its turn's text, its tool results,
/// and its temporary folder.
struct Ran {
    r#ref: Event,
    text: String,
    results: Vec<Event>,
    tmp: tempfile::TempDir,
}

/// `TestDSHPresetModes`: DSH's permission presets are its modes, known
/// before a session; each session's process starts with the one chosen, so
/// two sessions at once with different presets each have their own: the
/// read-only one cannot write, the other can. Unchosen, a session has DSH's
/// own default (never empty when modes are offered, 工单 #218). A resumed
/// session keeps its preset; one DSH does not have fails before its process
/// starts, and no overlay is left behind.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_preset_modes() {
    for own in ["", "read-only"] {
        let home = tmp();
        let presets = format!("FAKE_ACP_PRESETS={own}");
        let dsh_home = format!("DSH_HOME={}", real(&home));
        let mut f =
            fixture(&[&presets, "FAKE_ACP_CONFIG=1", "FAKE_ACP_MODELS=v4-pro", "FAKE_ACP_RESUME=resume", &dsh_home]);
        f.p = deepseek();
        let modes = vec![mode("read-only"), mode("workspace-write"), mode("danger-full-access")];
        let want_own = if own.is_empty() { "workspace-write" } else { own };
        // The machine's environment, which agents are checked in.
        f.p.agent.env = vec![presets.clone(), dsh_home.clone(), format!("FAKE_ACP_STATE={}", f.state)];
        let info = f.p.discover(Check::default()).await;
        assert!(info.available && info.modes == modes && info.own.mode == want_own, "discovered: {info:?}");
        f.p.agent.env.clear();
        let run = |mode: &'static str, resume: String, dir: String| {
            let f = &f;
            async move {
                let tmp = tmp();
                let spec = StartSpec {
                    work_dir: dir,
                    temp_dir: real(&tmp),
                    mode: mode.into(),
                    resume_ref: resume,
                    env: f.env.clone(),
                    gate: Some(f.rec.gate()),
                    prompt: "write out.txt hi\nconfig".into(),
                    ..Default::default()
                };
                let mut s = start_with(&f.p, spec).await.unwrap_or_else(|e| panic!("{mode}: {e}"));
                let (events, done) = s.collect().await;
                s.close().await;
                Ran {
                    r#ref: of(&events, EventKind::Ref)[0].clone(),
                    text: done.text,
                    results: of(&events, EventKind::ToolResult),
                    tmp,
                }
            }
        };
        let (ro, rw) = (tmp(), tmp());
        let (a, b) =
            tokio::join!(run("read-only", String::new(), real(&ro)), run("workspace-write", String::new(), real(&rw)));
        assert!(
            a.text == "config: v4-pro  read-only"
                && a.results.len() == 1
                && a.results[0].is_error
                && !ro.path().join("out.txt").exists(),
            "read-only: {:?} {:?}",
            a.text,
            a.results
        );
        assert!(
            b.text == "config: v4-pro  workspace-write"
                && b.results.len() == 1
                && !b.results[0].is_error
                && rw.path().join("out.txt").exists(),
            "workspace-write: {:?} {:?}",
            b.text,
            b.results
        );
        for r in [&a, &b] {
            let o = r.r#ref.offers.as_ref().expect("offers");
            assert!(o.modes == modes && o.own.mode == want_own && o.models.len() == 1, "offers: {o:?}");
            let left: Vec<_> = std::fs::read_dir(r.tmp.path()).unwrap().collect();
            assert!(left.is_empty(), "left behind: {left:?}");
        }
        // Unchosen: DSH's own default.
        let c = run("", String::new(), real(&tmp())).await;
        assert_eq!(c.text, format!("config: v4-pro  {want_own}"), "unchosen");
        // Resumed (a new process), the session keeps its preset.
        let r = run("read-only", a.r#ref.r#ref.clone(), real(&ro)).await;
        assert!(
            r.text == "config: v4-pro  read-only"
                && r.results.len() == 1
                && r.results[0].is_error
                && r.r#ref.offers.is_none(),
            "resumed: {:?} {:?}",
            r.text,
            r.results
        );
        let t = tmp();
        let spec = StartSpec {
            work_dir: real(&ro),
            temp_dir: real(&t),
            mode: "yolo".into(),
            prompt: "config".into(),
            env: f.env.clone(),
            ..Default::default()
        };
        let err = start_with(&f.p, spec).await.err().expect("yolo fails");
        assert!(
            kind(&err) == FailureKind::FAILURE_KIND_INVALID_REQUEST
                && err.to_string().contains(
                    r#"mode "yolo": not offered by the agent (available: read-only, workspace-write, danger-full-access)"#
                ),
            "{err}"
        );
    }
}

async fn run_model(f: &crate::acp::tests::Fixture, model: &str, mode: &str) -> (Event, String) {
    let t = tmp();
    let mut spec = f.spec("config");
    spec.temp_dir = real(&t);
    spec.model = model.into();
    spec.mode = mode.into();
    let mut s = start_with(&f.p, spec).await.unwrap();
    let (events, done) = s.collect().await;
    s.close().await;
    (of(&events, EventKind::Ref)[0].clone(), done.text)
}

/// `TestDSHModelChoice` (工单 #98): DSH tells its models only in a
/// session. A new one names those its configuration has and the one it
/// runs; one started with a model chosen of them runs that one, beside a
/// permission preset, and says so; one DSH does not offer fails the start.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_model_choice() {
    let mut f = fixture(&[
        "FAKE_ACP_PRESETS=",
        "FAKE_ACP_CONFIG=1",
        "FAKE_ACP_MODELS=deepseek/v4-pro,deepseek/v4-flash",
        "FAKE_ACP_EFFORTS=deepseek/v4-flash=high|max",
    ]);
    f.p = deepseek();
    let (r, ran) = run_model(&f, "", "").await;
    let o = r.offers.clone().expect("offers");
    assert!(
        o.models.len() == 2
            && o.models[1].id == "deepseek/v4-flash"
            && o.own.model == "deepseek/v4-pro"
            && r.model == "deepseek/v4-pro"
            && ran == "config: deepseek/v4-pro  workspace-write",
        "unchosen: {r:?}, ran {ran:?}"
    );
    let (r, ran) = run_model(&f, "deepseek/v4-flash", "read-only").await;
    let o = r.offers.clone().expect("offers");
    assert!(
        r.model == "deepseek/v4-flash"
            && ran == "config: deepseek/v4-flash  read-only"
            && o.models[1].efforts == Some(vec!["high".into(), "max".into()]),
        "chosen: {r:?}, ran {ran:?}"
    );
    let mut spec = f.spec("config");
    let t = tmp();
    spec.temp_dir = real(&t);
    spec.model = "deepseek/v3".into();
    spec.gate = None;
    let err = start_with(&f.p, spec).await.err().expect("not offered");
    assert!(
        err.to_string().contains(
            r#"model "deepseek/v3": not offered by the agent (available: deepseek/v4-pro, deepseek/v4-flash)"#
        ),
        "not offered: {err}"
    );
}

/// `dshProviders`: how DSH offers its models (工单 #98 补充): by provider,
/// its API and its account lines naming the same model differently, and a
/// custom provider (magpie's group route) in a model option of its own.
const DSH_PROVIDERS: &str = r#"[{"id":"llm","groups":[
 {"name":"DeepSeek","models":[{"value":"[\"deepseek\",\"deepseek-v4-flash\"]","name":"deepseek-v4-flash"},{"value":"[\"deepseek\",\"deepseek-v4-pro\"]","name":"deepseek-v4-pro"}]},
 {"name":"DeepSeek Account","models":[{"value":"[\"deepseek-account\",\"deepseek-v4-flash\"]","name":"DeepSeek-V4.1-Flash"}]}]},
 {"id":"custom_llm","groups":[{"name":"magpie","models":[{"value":"[\"magpie\",\"group/deepseek-v4.1\"]","name":"group/deepseek-v4.1"}]}]}]"#;

fn model(id: &str, name: &str, source: &str, efforts: Option<&[&str]>) -> Model {
    Model {
        id: id.into(),
        name: name.into(),
        source: source.into(),
        efforts: efforts.map(|e| e.iter().map(|x| x.to_string()).collect()),
        ..Default::default()
    }
}

/// `TestDSHModelsByProvider` (工单 #98 补充): each model DSH offers is
/// listed once — the same model by its API and its account lines is one,
/// both lines said — and every provider's, a custom one in a model option
/// of its own too, is listed and runs when chosen; the line not listed can
/// still be named.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_models_by_provider() {
    let providers = format!("FAKE_ACP_PROVIDERS={DSH_PROVIDERS}");
    let mut f = fixture(&["FAKE_ACP_PRESETS=", "FAKE_ACP_CONFIG=1", &providers]);
    f.p = deepseek();
    let (r, _) = run_model(&f, "", "").await;
    // Provider-first naming (工单 #117): "<provider> · <specific model ID>".
    let want = vec![
        model(
            r#"["deepseek","deepseek-v4-flash"]"#,
            "DeepSeek · deepseek-v4-flash",
            "DeepSeek · DeepSeek Account",
            None,
        ),
        model(r#"["deepseek","deepseek-v4-pro"]"#, "DeepSeek · deepseek-v4-pro", "DeepSeek", None),
        model(r#"["magpie","group/deepseek-v4.1"]"#, "magpie · deepseek-v4.1", "magpie", None),
    ];
    let o = r.offers.clone().expect("offers");
    assert!(o.models == want && o.own.model == r#"["deepseek","deepseek-v4-flash"]"#, "offered: {o:?}");
    for m in [r#"["magpie","group/deepseek-v4.1"]"#, r#"["deepseek-account","deepseek-v4-flash"]"#] {
        let (r, ran) = run_model(&f, m, "").await;
        assert!(
            r.model == m && ran == format!("config: {m}  workspace-write"),
            "{m}: ran {ran:?}, reported {:?}",
            r.model
        );
    }
    let mut spec = f.spec("config");
    let t = tmp();
    spec.temp_dir = real(&t);
    spec.model = "magpie/none".into();
    spec.gate = None;
    let err = start_with(&f.p, spec).await.err().expect("not offered");
    assert!(err.to_string().contains(r#"["magpie","group/deepseek-v4.1"]"#), "not offered: {err}");
}

/// 工单 #218: the probe finds every DSH model's reasoning efforts (a
/// custom_llm router's too), sets the first model back, and honors the
/// desktop profile's permission.defaultPreset when the acp dump has none.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_probe_custom_provider_efforts() {
    let (home, state) = (tmp(), tmp());
    let desktop = home.path().join("profiles").join("desktop");
    std::fs::create_dir_all(&desktop).unwrap();
    std::fs::write(desktop.join("cordis.patch.yml"), "- id: permission\n  config:\n    defaultPreset: read-only\n")
        .unwrap();
    let efforts = r#"["deepseek","deepseek-v4-flash"]=low|high;["deepseek","deepseek-v4-pro"]=medium|high;["magpie","group/deepseek-v4.1"]=low|medium|high|max"#;
    let mut p = deepseek();
    p.agent.env = vec![
        format!("DSH_HOME={}", real(&home)),
        "FAKE_ACP_PRESETS=".into(),
        "FAKE_ACP_CONFIG=1".into(),
        format!("FAKE_ACP_PROVIDERS={DSH_PROVIDERS}"),
        format!("FAKE_ACP_EFFORTS={efforts}"),
        "FAKE_ACP_CLOSE=1".into(),
        format!("FAKE_ACP_STATE={}", real(&state)),
    ];
    let info = p.discover(Check::default().on_purpose()).await;
    assert!(
        info.available
            && info.own.mode == "read-only"
            && info.own.model == r#"["deepseek","deepseek-v4-flash"]"#
            && info.some_efforts
            && info.models_at.is_some(),
        "discover info: {info:?}"
    );
    let want = vec![
        model(
            r#"["deepseek","deepseek-v4-flash"]"#,
            "DeepSeek · deepseek-v4-flash",
            "DeepSeek · DeepSeek Account",
            Some(&["low", "high"]),
        ),
        model(r#"["deepseek","deepseek-v4-pro"]"#, "DeepSeek · deepseek-v4-pro", "DeepSeek", Some(&["medium", "high"])),
        model(
            r#"["magpie","group/deepseek-v4.1"]"#,
            "magpie · deepseek-v4.1",
            "magpie",
            Some(&["low", "medium", "high", "max"]),
        ),
    ];
    assert_eq!(info.models, want, "probed models");
    // Found: a passive check keeps it.
    let again = p.discover(Check::default()).await;
    assert!(again.models == want && again.models_at == info.models_at, "kept: {again:?}");
}

/// `TestDSHCompactionFromItsLog` (工单 #292): DSH says nothing over ACP
/// when it compacts a session's context; Aide finds it in the session's log
/// once the context it reports drops, and tells it once. Another agent's
/// drop, or a drop with no new compaction in the log, tells nothing.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_compaction_from_its_log() {
    let home = tmp();
    let dsh_home = format!("DSH_HOME={}", real(&home));
    let mut f = fixture(&["FAKE_ACP_PRESETS=", &dsh_home]);
    f.p = deepseek();
    let mut s = f.start("say looked\ncompact\nsay done", "", "").await.unwrap();
    let (events, _) = s.collect().await;
    let kinds: Vec<EventKind> = events
        .iter()
        .filter(|e| e.kind == EventKind::Compacted || e.kind == EventKind::AgentMessage)
        .map(|e| e.kind)
        .collect();
    // Where it happened: after what DSH wrote before it.
    assert_eq!(kinds, [EventKind::AgentMessage, EventKind::Compacted, EventKind::AgentMessage], "events: {events:?}");
    // The next turn's drop finds no compaction it has not told.
    s.send("context-size 131072\nsay again").await;
    let (events, _) = s.collect().await;
    assert!(of(&events, EventKind::Compacted).is_empty(), "told again: {events:?}");
    s.close().await;

    // Another agent's drop is not DSH's: its log is not read.
    let other = tmp();
    let other_home = format!("DSH_HOME={}", real(&other));
    let f = fixture(&[&other_home]);
    let mut s = f.start("compact\nsay b", "", "").await.unwrap();
    let (events, _) = s.collect().await;
    assert!(of(&events, EventKind::Compacted).is_empty(), "another agent: {events:?}");
    s.close().await;
}

/// The acp profile as `dsh --dump-config` prints it: its llm-pi-ai row,
/// here with a provider of its own.
const ACP_DUMP: &str = "- id: credentials
  name: '@deepseek-ai/dsh-credentials-local'
- id: llm-pi-ai
  name: '@deepseek-ai/dsh-llm-pi-ai'
  config:
    retry: 2
    providers:
      mine:
        apiKeyEnv: MINE_KEY
- id: session-persistence-jsonl
  name: '@deepseek-ai/dsh-session-persistence-jsonl'
  config:
    root: !!js dshHomePath('sessions')
";

/// The desktop profile's patch layer, as DSH's settings write it.
const DESKTOP_PATCH: &str = "# the owner's
- id: permission
  config:
    defaultPreset: read-only
- id: llm-pi-ai
  config:
    providers:
      magpie:
        displayName: Magpie
        apiKeyEnv: MAGPIE_API_KEY
        api: openai-completions
        baseURL: !!js env.MAGPIE_URL
        models:
          - id: v4-flash
      mine:
        apiKeyEnv: OTHER_KEY
";

/// `TestDSHProvidersPatch`: the overlay is the acp profile's row with the
/// desktop profile's providers added: the acp profile's own stay as they
/// are, and so does the rest of its row; !!js values reach dsh as written.
#[test]
fn dsh_providers_patch_adds_the_desktops() {
    let d = tmp();
    let desktop = dsh_desktop_providers(&desktop_home(&d, DESKTOP_PATCH)).expect("the desktop profile's providers");
    let (b, added) = dsh_providers_patch(ACP_DUMP.as_bytes(), Some(&desktop)).unwrap().expect("an overlay");
    assert_eq!(added, ["magpie"]);
    let got = yaml::parse(&b).unwrap().unwrap();
    assert_eq!(got.content.len(), 1, "overlay {b}");
    let row = &got.content[0];
    let c = row.get("config").unwrap();
    let providers = c.get("providers").unwrap();
    let field = |p: &str, k: &str| value(providers.get(p), k).map(|n| n.value.clone()).unwrap_or_default();
    assert!(
        row.get("id").unwrap().value == "llm-pi-ai"
            && c.get("retry").unwrap().value == "2"
            && providers.pairs().count() == 2
            && field("mine", "apiKeyEnv") == "MINE_KEY"
            && field("magpie", "api") == "openai-completions"
            && field("magpie", "apiKeyEnv") == "MAGPIE_API_KEY",
        "overlay:\n{b}"
    );
    assert!(b.contains("baseURL: !!js env.MAGPIE_URL"), "a !!js value changed:\n{b}");
}

/// `TestDSHProvidersNoPatch`: nothing to add, nothing to overlay: no
/// desktop profile, none of its own providers, all of them the acp
/// profile's already, or no llm-pi-ai row to give them to.
#[test]
fn dsh_providers_no_patch() {
    let (d1, d2, d3) = (tmp(), tmp(), tmp());
    assert!(dsh_desktop_providers(&desktop_home(&d1, "")).is_none(), "providers without a desktop profile");
    assert!(
        dsh_desktop_providers(&desktop_home(&d2, "- id: permission\n  config:\n    defaultPreset: read-only\n"))
            .is_none(),
        "providers from a patch layer without them"
    );
    let desktop = dsh_desktop_providers(&desktop_home(&d3, DESKTOP_PATCH)).unwrap();
    for (name, dump) in [
        (
            "all the acp profile's",
            "- id: llm-pi-ai\n  name: '@deepseek-ai/dsh-llm-pi-ai'\n  config:\n    providers:\n      magpie: {}\n      mine: {}\n",
        ),
        ("no row", "- id: credentials\n  name: '@deepseek-ai/dsh-credentials-local'\n"),
        ("turned off", "- id: llm-pi-ai\n  name: '@deepseek-ai/dsh-llm-pi-ai'\n  disabled: true\n"),
    ] {
        assert!(dsh_providers_patch(dump.as_bytes(), Some(&desktop)).unwrap().is_none(), "{name}");
    }
    // A row without config gets one with the providers only.
    let (b, added) = dsh_providers_patch(b"- id: llm-pi-ai\n  name: '@deepseek-ai/dsh-llm-pi-ai'\n", Some(&desktop))
        .unwrap()
        .expect("an overlay");
    assert!(
        added == ["magpie", "mine"] && b.starts_with("- config:\n    providers:\n"),
        "a row without config: {b} {added:?}"
    );
}

/// `TestDSHHome`: $DSH_HOME as the session's environment has it, else
/// ~/.dsh.
#[test]
fn dsh_home_from_env() {
    assert_eq!(dsh_home(&["DSH_HOME=/a".into(), "DSH_HOME=/b".into()]), "/b");
    assert_eq!(dsh_home(&["PATH=/bin".into()]), format!("{}/.dsh", crate::acp::home_dir()));
}

// ---- dshkeys_test.go ----

/// `fakeDSH`: this binary, started as DSH, answers ACP as DSH does around
/// its credentials store (工单 #172): its first turn fails for DeepSeek's
/// key; asked again, its model's provider offers three models when the key
/// has loaded meanwhile ("late"), that one alone when there is none
/// ("missing"). "stop" is "late" with the owner stopping the turn while
/// Aide asks: the answer waits for the session/cancel. Each method is
/// written to $FAKE_DSH_LOG, a line each.
#[test]
#[ignore]
fn fake_dsh_main() {
    let Ok(mode) = std::env::var("AIDE_TEST_FAKE_DSH") else { return };
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::env::var("FAKE_DSH_LOG").unwrap_or_default())
        .ok();
    let out = std::io::stdout();
    let send = |v: serde_json::Value| {
        let mut o = out.lock();
        let _ = writeln!(o, "{v}");
        let _ = o.flush();
    };
    let options = |models: &[&str]| {
        let choices: Vec<_> =
            models.iter().map(|m| json!({"value": format!("[\"deepseek-official\",\"{m}\"]"), "name": m})).collect();
        json!([{"id": "model", "category": "model", "type": "select", "currentValue": "[\"deepseek-official\",\"flash\"]",
            "options": [{"group": "deepseek-official", "name": "DeepSeek", "options": choices}]}])
    };
    let mut prompts = 0;
    let mut held: Option<serde_json::Value> = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(m) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let method = m["method"].as_str().unwrap_or("").to_string();
        if method.is_empty() {
            continue;
        }
        if let Some(l) = log.as_mut() {
            let _ = writeln!(l, "{method}");
        }
        let id = m["id"].clone();
        let reply = |result: serde_json::Value| send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        match method.as_str() {
            "initialize" => reply(json!({"protocolVersion": 1, "agentCapabilities": {}})),
            "session/new" => reply(json!({"sessionId": "dsh-1", "configOptions": options(&["flash"])})),
            "session/set_config_option" => {
                if mode == "stop" && prompts == 1 {
                    held = Some(id);
                    continue;
                }
                if mode == "late" {
                    reply(json!({"configOptions": options(&["flash", "pro", "chat"])}));
                } else {
                    reply(json!({"configOptions": options(&["flash"])}));
                }
            }
            "session/prompt" => {
                prompts += 1;
                if prompts == 1 || mode == "missing" {
                    send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603,
                        "message": "Internal error: turn failed: llm-deepseek: no API key for provider route \"deepseek-official\"; store DEEPSEEK_API_KEY through the credentials service (the web Models page writes it), or export DEEPSEEK_API_KEY in the launching environment"}}));
                    continue;
                }
                send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "dsh-1",
                    "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "done"}}}}));
                reply(json!({"stopReason": "end_turn"}));
            }
            "session/cancel" => {
                if let Some(h) = held.take() {
                    send(
                        json!({"jsonrpc": "2.0", "id": h, "result": {"configOptions": options(&["flash", "pro", "chat"])}}),
                    );
                }
            }
            _ => reply(json!({})),
        }
    }
    std::process::exit(0);
}

/// `TestDSHKeyNotLoadedYet` (工单 #172): a DSH process's first turn that
/// failed for a key DSH had not loaded yet is sent again once, and runs;
/// one whose key is missing indeed fails as it did, sent once.
#[tokio::test(flavor = "multi_thread")]
async fn dsh_key_not_loaded_yet() {
    let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
    for mode in ["late", "missing", "stop"] {
        let (logs, home, work, t) = (tmp(), tmp(), tmp(), tmp());
        let log = format!("{}/calls", real(&logs));
        let p = Provider {
            agent: Agent {
                name: "deepseek".into(),
                command: "dsh".into(),
                args: ["acp::dsh::tests::fake_dsh_main", "--exact", "--ignored", "--nocapture", "-q"]
                    .map(String::from)
                    .to_vec(),
                dsh_presets: true,
                ..Default::default()
            },
            binary: exe.clone(),
            ..Default::default()
        };
        let mut env = environ();
        env.extend([
            format!("AIDE_TEST_FAKE_DSH={mode}"),
            format!("FAKE_DSH_LOG={log}"),
            format!("DSH_HOME={}", real(&home)),
        ]);
        let spec =
            StartSpec { work_dir: real(&work), temp_dir: real(&t), prompt: "hi".into(), env, ..Default::default() };
        let mut s: Run = start_with(&p, spec).await.unwrap_or_else(|e| panic!("{mode}: {e}"));
        if mode == "stop" {
            // The owner stops the turn as Aide asks whether the key has loaded.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !std::fs::read_to_string(&log)
                .unwrap_or_default()
                .contains("session/prompt\nsession/set_config_option\n")
            {
                assert!(std::time::Instant::now() < deadline, "not asked whether the key has loaded");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            s.s.interrupt().await.unwrap();
        }
        let (_, done) = s.collect().await;
        let prompts = std::fs::read_to_string(&log).unwrap_or_default().matches("session/prompt").count();
        match mode {
            "late" => assert!(
                !done.is_error && done.text == "done" && prompts == 2,
                "sent again once and ran: {done:?}, {prompts} prompts"
            ),
            "stop" => assert!(
                done.is_error && done.text == "interrupted" && done.failure.is_none() && prompts == 1,
                "stopped, not sent again: {done:?}, {prompts} prompts"
            ),
            _ => assert!(
                done.is_error
                    && done.failure.as_ref().is_some_and(|f| f.kind == FailureKind::FAILURE_KIND_MISSING_CREDENTIALS)
                    && prompts == 1,
                "failed as it did: {done:?}, {prompts} prompts"
            ),
        }
        s.close().await;
    }
}

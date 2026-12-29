//! modelcatalog_test.go.

use std::sync::Arc;

use aide_catalog::modelcatalog::{Catalog, Options};
use aide_provider::{Info, Model};

use crate::Machine;
use crate::machine::Config;

/// TestMachineStatusEnrichesKnownModelsOnly.
#[tokio::test]
async fn status_enriches_known_models_only() {
    let dir = tempfile::tempdir().unwrap();
    let m = Machine::open_for_test(Config {
        data_dir: dir.path().to_path_buf(),
        log: Some(Arc::new(|_, _, _| {})),
        model_catalog: Some(Arc::new(Catalog::open(Options::default()))),
        ..Default::default()
    })
    .unwrap()
    .shared();
    let model = |id: &str, name: &str, resolved: &str| Model {
        id: id.into(),
        name: name.into(),
        resolved: resolved.into(),
        ..Default::default()
    };
    m.mu.lock().unwrap().infos.insert(
        "claude".into(),
        Info {
            available: true,
            logged_in: true,
            models: vec![
                model("sonnet", "Anthropic · claude-sonnet-4-5", "claude-sonnet-4-5"),
                model("private-custom-9", "Custom · private-custom-9", ""),
            ],
            ..Default::default()
        },
    );

    let st = m.status();
    let c = st.model_catalog.as_option().expect("model_catalog");
    assert!(c.source == "snapshot" && c.model_count >= 10, "unexpected model_catalog status: {c:?}");
    let models = &st.agents[0].models;
    assert_eq!(models.len(), 2, "claude's models");
    let known = &models[0];
    assert_eq!((known.context_window, known.max_output_tokens), (200000, 64000));
    assert_eq!((known.input_cost_per_million, known.output_cost_per_million), (3.0, 15.0));
    assert!(!known.capabilities.is_empty(), "expected capabilities on a known model");
    let unknown = &models[1];
    assert_eq!(unknown.name, "Custom · private-custom-9");
    assert!(
        unknown.context_window == 0
            && unknown.max_output_tokens == 0
            && unknown.capabilities.is_empty()
            && unknown.input_cost_per_million == 0.0
            && unknown.output_cost_per_million == 0.0,
        "an unknown model has no metadata: {unknown:?}"
    );

    // The alias "sonnet" is claude-sonnet-4-5 here ($3/1M in, $15/1M out).
    let est = m.estimate_turn_cost("claude", "sonnet", 1_000_000, 100_000).expect("an estimate");
    assert!((est - 4.5).abs() < 1e-9, "{est}");
    assert_eq!(m.estimate_turn_cost("claude", "private-custom-9", 1_000_000, 100_000), None);
}

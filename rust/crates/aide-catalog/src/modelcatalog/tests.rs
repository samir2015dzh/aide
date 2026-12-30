use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;

use super::parse::family_of;
use super::*;
use crate::testserver::{Reply, Server};

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// A clock the test moves.
fn clock(start: &str) -> (Arc<Mutex<Timestamp>>, Arc<dyn Fn() -> Timestamp + Send + Sync>) {
    let now = Arc::new(Mutex::new(ts(start)));
    let n = now.clone();
    (now, Arc::new(move || *n.lock().unwrap()))
}

fn quiet() -> Option<Log> {
    Some(Arc::new(|_: &str, _: &str, _: &[(&str, String)]| {}))
}

fn advance(now: &Mutex<Timestamp>, hours: i64) {
    let mut n = now.lock().unwrap();
    *n = n.checked_add(jiff::SignedDuration::from_hours(hours)).unwrap();
}

#[test]
fn open_cold_start_uses_embedded_snapshot() {
    let cat = Catalog::open(Options { log: quiet(), ..Options::default() });
    let st = cat.status();
    assert_eq!(st.source, SOURCE_SNAPSHOT);
    assert!(st.model_count >= 10, "model count = {}", st.model_count);

    // Exact match by the resolved id, and by a provider-prefixed one.
    let e = cat.lookup("sonnet", "claude-sonnet-4-5").expect("claude-sonnet-4-5");
    assert_eq!((e.context_window, e.max_output_tokens), (200000, 64000));
    assert!(e.capability_names().contains(&"vision".into()) && e.capability_names().contains(&"tools".into()), "{e:?}");
    assert_eq!((e.input_cost_per_million, e.output_cost_per_million), (3.0, 15.0));
    assert!(cat.lookup("anthropic/claude-sonnet-4-5", "").is_some());

    // Strictly exact: unknown, custom or prefix-similar models never match.
    for bad in ["claude-sonnet-4-5-custom", "claude-sonnet", "my-private-model", "gpt-5-turbo-internal"] {
        assert!(cat.lookup(bad, "").is_none(), "{bad} matched");
    }
}

#[tokio::test]
async fn sync_dual_source_merge_cache_and_failure_fallback() {
    let fail = Arc::new(AtomicBool::new(false));
    let f = fail.clone();
    let srv = Server::start(move |path| {
        if f.load(Ordering::SeqCst) {
            return Reply::Full(502, b"upstream down\n".to_vec());
        }
        match path {
            "/models.dev" => Reply::ok(
                r#"{"acme": {"models": {"acme-pro-2": {"id": "acme-pro-2", "canonical_model_id": "acme/acme-pro-2",
                    "tool_call": true, "reasoning": true, "modalities": {"input": ["text", "image"]},
                    "limit": {"context": 256000, "output": 32000}, "cost": {"input": 2.5, "output": 10.0}}}}}"#,
            ),
            "/litellm" => Reply::ok(
                r#"{"sample_spec": {"max_tokens": 100},
                    "acme-pro-2": {"max_input_tokens": 256000, "max_output_tokens": 32000,
                        "input_cost_per_token": 0.000003, "output_cost_per_token": 0.000012, "supports_response_schema": true},
                    "litellm-only-1": {"max_input_tokens": 128000, "max_output_tokens": 16384,
                        "input_cost_per_token": 0.0000005, "output_cost_per_token": 0.0000015, "supports_function_calling": true}}"#,
            ),
            _ => Reply::Full(404, b"404 page not found\n".to_vec()),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("model-catalog.json");
    let (now, now_fn) = clock("2026-11-25T12:00:00Z");
    let cat = Catalog::open(Options {
        cache_path: Some(cache.clone()),
        models_dev_url: format!("{}/models.dev", srv.url),
        litellm_url: format!("{}/litellm", srv.url),
        now: Some(now_fn),
        log: quiet(),
        ..Options::default()
    });
    cat.sync().await.unwrap();
    let st = cat.status();
    assert_eq!(
        (st.source.as_str(), st.last_error.as_str(), st.synced_at),
        (SOURCE_SYNCED, "", Some(ts("2026-11-25T12:00:00Z")))
    );

    // Capabilities from both, prices per 1M (LiteLLM's per token × 1e6).
    let acme = cat.lookup("acme-pro-2", "").expect("acme-pro-2");
    assert_eq!((acme.context_window, acme.max_output_tokens), (256000, 32000));
    assert_eq!(acme.capability_names(), ["reasoning", "structured_output", "tools", "vision"]);
    assert!((acme.input_cost_per_million - 3.0).abs() < 1e-9 && (acme.output_cost_per_million - 12.0).abs() < 1e-9);

    let ll = cat.lookup("litellm-only-1", "").expect("litellm-only-1");
    assert!((ll.input_cost_per_million - 0.5).abs() < 1e-9 && (ll.output_cost_per_million - 1.5).abs() < 1e-9);
    // 1,000,000 input ($0.5) + 2,000,000 output ($3.0) = $3.50.
    let est = cat.estimate_cost_usd("litellm-only-1", "", 1_000_000, 2_000_000).unwrap();
    assert!((est - 3.5).abs() < 1e-9);
    assert!(cat.estimate_cost_usd("unknown-custom-model", "", 1000, 1000).is_none());

    // An upstream failure keeps the catalog and records the error.
    fail.store(true, Ordering::SeqCst);
    advance(&now, 1);
    assert!(cat.sync().await.is_err());
    let st = cat.status();
    assert!(!st.last_error.is_empty());
    assert_eq!(st.last_attempt_at, Some(ts("2026-11-25T13:00:00Z")));
    assert!(cat.lookup("acme-pro-2", "").is_some());

    // Opened again, the cache loads offline.
    let again = Catalog::open(Options { cache_path: Some(cache), log: quiet(), ..Options::default() });
    assert_eq!(again.status().source, SOURCE_CACHE);
    assert!(again.lookup("acme-pro-2", "").is_some());
}

/// The same model ids under resellers sorted before and after the
/// first-party provider, each with other prices, limits and capabilities.
const RESELLER_MODELS_DEV: &str = r#"{
	"aaa-resale": {"models": {
		"claude-opus-4-5": {"id": "claude-opus-4-5", "reasoning": true, "limit": {"context": 100000, "output": 8000}, "cost": {"input": 15, "output": 75}},
		"kimi-k2": {"id": "kimi-k2", "limit": {"context": 131072, "output": 8192}, "cost": {"input": 0.58, "output": 2.32}}
	}},
	"anthropic": {"models": {
		"claude-opus-4-5": {"id": "claude-opus-4-5", "tool_call": true, "modalities": {"input": ["text", "image"], "output": ["text"]}, "limit": {"context": 200000, "output": 64000}, "cost": {"input": 5, "output": 25}},
		"claude-sonnet-4-5": {"id": "claude-sonnet-4-5", "tool_call": true, "modalities": {"input": ["text"], "output": ["text"]}, "limit": {"context": 200000, "output": 64000}, "cost": {"input": 3, "output": 15}}
	}},
	"alibaba": {"models": {
		"kimi-k3": {"id": "kimi-k3", "limit": {"context": 64000, "output": 4000}, "cost": {"input": 9, "output": 9}}
	}},
	"google": {"models": {
		"gemini-embedding-001": {"id": "gemini-embedding-001", "modalities": {"input": ["text"], "output": ["text"]}, "limit": {"context": 2048, "output": 3072}, "cost": {"input": 0.15}}
	}},
	"moonshotai": {"models": {
		"kimi-k3": {"id": "kimi-k3", "modalities": {"input": ["text"], "output": ["text"]}, "limit": {"context": 262144, "output": 32768}, "cost": {"input": 0.6, "output": 2.5}}
	}},
	"openai": {"models": {
		"gpt-image-1": {"id": "gpt-image-1", "modalities": {"input": ["text"], "output": ["image"]}, "limit": {"context": 32000}, "cost": {"input": 5, "output": 40}}
	}},
	"opencode": {"models": {
		"kimi-k2": {"id": "kimi-k2", "limit": {"context": 262144, "output": 262144}, "cost": {"input": 0.4, "output": 2.5}}
	}},
	"openrouter": {"models": {
		"anthropic/claude-opus-4-5": {"id": "anthropic/claude-opus-4-5", "limit": {"context": 200000, "output": 32000}, "cost": {"input": 7, "output": 30}}
	}},
	"zzz-resale": {"models": {
		"claude-opus-4-5": {"id": "claude-opus-4-5", "structured_output": true, "limit": {"context": 1000000, "output": 1}, "cost": {"input": 99, "output": 99}},
		"acme-pro-2": {"id": "acme-pro-2", "canonical_model_id": "acme/acme-pro-2", "limit": {"context": 1, "output": 1}, "cost": {"input": 50, "output": 50}},
		"mystery-1": {"id": "mystery-1", "limit": {"context": 8000, "output": 1000}, "cost": {"input": 1, "output": 1}}
	}},
	"acme": {"models": {
		"acme-pro-2": {"id": "acme-pro-2", "canonical_model_id": "acme/acme-pro-2", "limit": {"context": 256000, "output": 32000}, "cost": {"input": 2.5, "output": 10}}
	}}
}"#;

const RESELLER_LITELLM: &str = r#"{
	"sample_spec": {"max_tokens": 100},
	"azure_ai/claude-opus-4-5": {"litellm_provider": "azure_ai", "max_input_tokens": 100000, "input_cost_per_token": 0.000009, "output_cost_per_token": 0.00009},
	"claude-opus-4-5": {"litellm_provider": "anthropic", "max_input_tokens": 200000, "max_output_tokens": 64000, "input_cost_per_token": 0.000005, "output_cost_per_token": 0.000025},
	"aaa-proxy/deepseek-chat": {"litellm_provider": "aaa-proxy", "max_input_tokens": 1000, "input_cost_per_token": 0.00000019, "output_cost_per_token": 0.00000019},
	"deepseek/deepseek-chat": {"litellm_provider": "deepseek", "max_input_tokens": 131072, "max_output_tokens": 8192, "input_cost_per_token": 0.00000028, "output_cost_per_token": 0.00000042},
	"gemini-2.5-pro": {"litellm_provider": "vertex_ai-language-models", "max_input_tokens": 1048576, "input_cost_per_token": 0.00000125, "output_cost_per_token": 0.00001},
	"gemini/gemini-2.5-pro": {"litellm_provider": "gemini", "max_input_tokens": 2000, "input_cost_per_token": 0.000002, "output_cost_per_token": 0.00002},
	"kimi-k2-thinking": {"litellm_provider": "volcengine", "max_input_tokens": 256000, "input_cost_per_token": 0.0000006, "output_cost_per_token": 0.0000025},
	"vercel_ai_gateway/moonshotai/kimi-k2": {"litellm_provider": "vercel_ai_gateway", "max_input_tokens": 131072, "input_cost_per_token": 0.00000055, "output_cost_per_token": 0.0000022},
	"together-only-1": {"litellm_provider": "together_ai", "max_input_tokens": 32000, "input_cost_per_token": 0.0000002, "output_cost_per_token": 0.0000002}
}"#;

#[test]
fn parse_models_dev_bare_id_from_first_party_only() {
    let got = parse_models_dev(RESELLER_MODELS_DEV.as_bytes()).unwrap();
    // The first-party entry wins whole, whatever sorts around it.
    let want = Entry {
        id: "claude-opus-4-5".into(),
        context_window: 200000,
        max_output_tokens: 64000,
        capabilities: capability_set(["tools", "vision"]),
        input_cost_per_million: 5.0,
        output_cost_per_million: 25.0,
    };
    assert_eq!(got["claude-opus-4-5"], want);
    let k3 = &got["kimi-k3"];
    assert_eq!((k3.input_cost_per_million, k3.context_window), (0.6, 262144), "moonshotai's");
    // A family with no rule uses canonical_model_id's owner.
    let acme = &got["acme-pro-2"];
    assert_eq!((acme.input_cost_per_million, acme.context_window), (2.5, 256000));
    // With no first-party listing there is no bare entry at all.
    for id in ["kimi-k2", "mystery-1"] {
        assert!(!got.contains_key(id), "{id} taken from a reseller: {:?}", got.get(id));
    }
    // Reseller listings stay addressable by their qualified key.
    for (key, price) in [
        ("aaa-resale/claude-opus-4-5", 15.0),
        ("zzz-resale/claude-opus-4-5", 99.0),
        ("anthropic/claude-opus-4-5", 5.0),
        ("opencode/kimi-k2", 0.4),
        ("openrouter/anthropic/claude-opus-4-5", 7.0),
        ("zzz-resale/mystery-1", 1.0),
        ("alibaba/kimi-k3", 9.0),
        ("moonshotai/kimi-k3", 0.6),
        ("aaa-resale/kimi-k2", 0.58),
        ("zzz-resale/acme-pro-2", 50.0),
    ] {
        assert_eq!(got.get(key).map(|e| e.input_cost_per_million), Some(price), "{key}");
    }
}

#[test]
fn parse_litellm_prefers_first_party() {
    let got = parse_litellm(RESELLER_LITELLM.as_bytes()).unwrap();
    for (id, price) in [
        ("claude-opus-4-5", 5.0), // unprefixed anthropic, not azure_ai
        ("deepseek-chat", 0.28),  // deepseek/, not the cheaper proxy
        ("gemini-2.5-pro", 1.25), // unprefixed vertex before gemini/
        ("together-only-1", 0.2), // no known publisher: as LiteLLM names it
        ("azure_ai/claude-opus-4-5", 9.0),
        ("aaa-proxy/deepseek-chat", 0.19),
        ("volcengine/kimi-k2-thinking", 0.6),
    ] {
        assert_eq!(got.get(id).map(|e| e.input_cost_per_million), Some(price), "{id}");
    }
    let d = &got["deepseek-chat"];
    assert_eq!((d.id.as_str(), d.context_window), ("deepseek-chat", 131072));
    for id in ["kimi-k2-thinking", "kimi-k2"] {
        assert!(!got.contains_key(id), "{id} taken from a reseller");
    }
}

async fn reseller_server() -> Server {
    Server::start(|path| match path {
        "/models.dev" => Reply::ok(RESELLER_MODELS_DEV),
        "/litellm" => Reply::ok(RESELLER_LITELLM),
        _ => Reply::Full(404, Vec::new()),
    })
    .await
}

#[tokio::test]
async fn sync_first_party_wins_across_sources() {
    let srv = reseller_server().await;
    let cat = Catalog::open(Options {
        models_dev_url: format!("{}/models.dev", srv.url),
        litellm_url: format!("{}/litellm", srv.url),
        log: quiet(),
        ..Options::default()
    });
    cat.sync().await.unwrap();
    assert_eq!(cat.estimate_cost_usd("opus", "claude-opus-4-5", 1_000_000, 1_000_000), Some(30.0), "$5/$25");
    assert_eq!(cat.lookup("opencode/kimi-k2", "").map(|e| e.input_cost_per_million), Some(0.4));
    assert!(cat.lookup("kimi-k2", "").is_none(), "kimi-k2 matched a reseller's entry");
}

#[tokio::test]
async fn sync_partial_failure_keeps_failed_source_data() {
    let md_down = Arc::new(AtomicBool::new(false));
    let ll_down = Arc::new(AtomicBool::new(false));
    let ll_price = Arc::new(Mutex::new("0.000001".to_string()));
    let (m, l, p) = (md_down.clone(), ll_down.clone(), ll_price.clone());
    let srv = Server::start(move |path| match path {
        "/models.dev" if !m.load(Ordering::SeqCst) => Reply::ok(
            r#"{"acme": {"models": {"md-only-1": {"id": "md-only-1", "canonical_model_id": "acme/md-only-1", "limit": {"context": 64000}, "cost": {"input": 2, "output": 4}}}}}"#,
        ),
        "/litellm" if !l.load(Ordering::SeqCst) => Reply::ok(format!(
            r#"{{"ll-only-1": {{"max_input_tokens": 32000, "input_cost_per_token": {}}}}}"#,
            p.lock().unwrap()
        )),
        _ => Reply::Full(502, b"down\n".to_vec()),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("model-catalog.json");
    let (now, now_fn) = clock("2026-11-25T12:00:00Z");
    let opts = Options {
        cache_path: Some(cache.clone()),
        models_dev_url: format!("{}/models.dev", srv.url),
        litellm_url: format!("{}/litellm", srv.url),
        now: Some(now_fn),
        log: quiet(),
        ..Options::default()
    };
    let cat = Catalog::open(opts.clone());
    cat.sync().await.unwrap();
    let full_at = Some(*now.lock().unwrap());

    // models.dev fails, LiteLLM answers with a new price.
    md_down.store(true, Ordering::SeqCst);
    *ll_price.lock().unwrap() = "0.000003".into();
    advance(&now, 1);
    let err = cat.sync().await.unwrap_err();
    assert!(err.contains("models.dev"), "{err}");
    assert_eq!(cat.lookup("md-only-1", "").map(|e| e.input_cost_per_million), Some(2.0));
    assert_eq!(cat.lookup("ll-only-1", "").map(|e| e.input_cost_per_million), Some(3.0), "LiteLLM not refreshed");
    let st = cat.status();
    assert_eq!(st.synced_at, full_at);
    assert_eq!(st.last_attempt_at, Some(*now.lock().unwrap()));
    assert!(st.last_error.contains("models.dev"));
    let again = Catalog::open(Options { cache_path: Some(cache.clone()), log: quiet(), ..Options::default() });
    assert!(again.lookup("md-only-1", "").is_some(), "a partial sync's cache lost the models.dev-only model");
    assert_eq!(again.status().synced_at, full_at);

    // And the other way round, starting from the cache.
    md_down.store(false, Ordering::SeqCst);
    ll_down.store(true, Ordering::SeqCst);
    let cat = Catalog::open(opts);
    advance(&now, 1);
    assert!(cat.sync().await.is_err(), "want a litellm error");
    assert!(cat.lookup("ll-only-1", "").is_some(), "LiteLLM-only model dropped after a LiteLLM failure");
    assert_eq!(cat.status().synced_at, full_at);

    // A full sync moves synced_at on again.
    ll_down.store(false, Ordering::SeqCst);
    advance(&now, 1);
    cat.sync().await.unwrap();
    let st = cat.status();
    assert_eq!((st.synced_at, st.last_error.as_str()), (Some(*now.lock().unwrap()), ""));
}

#[tokio::test]
async fn run_retries_soon_after_failed_sync() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let srv = Server::start(move |path| {
        if path == "/litellm" && h.fetch_add(1, Ordering::SeqCst) == 0 {
            return Reply::Full(502, b"down\n".to_vec()); // the first sync fails
        }
        match path {
            "/models.dev" => Reply::ok("{}"),
            _ => Reply::ok(r#"{"ll-only-1": {"max_input_tokens": 32000}}"#),
        }
    })
    .await;
    let cat = Arc::new(Catalog::open(Options {
        models_dev_url: format!("{}/models.dev", srv.url),
        litellm_url: format!("{}/litellm", srv.url),
        sync_interval: Duration::from_secs(3600),
        retry_interval: Duration::from_millis(10),
        log: quiet(),
        ..Options::default()
    }));
    let c = cat.clone();
    let task = tokio::spawn(async move { c.run().await });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while hits.load(Ordering::SeqCst) < 2 {
        assert!(std::time::Instant::now() < deadline, "no retry after a failed first sync");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    while cat.lookup("ll-only-1", "").is_none() {
        assert!(std::time::Instant::now() < deadline, "the retry did not load the catalog");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    task.abort();
}

#[test]
fn build_snapshot_uses_first_party_data() {
    let at = ts("2026-11-26T00:00:00Z");
    let (data, missing) = build_snapshot(RESELLER_MODELS_DEV.as_bytes(), RESELLER_LITELLM.as_bytes(), at).unwrap();
    let snap = Persisted::decode(&data).unwrap_or_else(|e| panic!("{e}\n{}", String::from_utf8_lossy(&data)));
    assert_eq!((snap.source.as_str(), snap.synced_at), (SOURCE_SNAPSHOT, Some(at)));
    let ids: Vec<&str> = snap.models.iter().map(|(id, _)| id).collect();
    // First-party text models of shipped families, and extras LiteLLM's
    // first party has; no reseller keys, embeddings, image models, families
    // the app does not ship, or ids no first party lists.
    assert_eq!(ids, ["claude-opus-4-5", "claude-sonnet-4-5", "deepseek-chat", "kimi-k3"]);
    let e = snap.models.get("claude-opus-4-5").unwrap();
    assert_eq!((e.input_cost_per_million, e.output_cost_per_million, e.context_window), (5.0, 25.0, 200000));
    assert!(missing.contains(&"gpt-5-codex".into()) && !missing.contains(&"deepseek-chat".into()), "{missing:?}");
}

/// The snapshot is generated, so it carries upstream's first-party prices
/// (claude-opus-4-5 was written by hand at $15/$75), and only models of the
/// families the app ships with.
#[test]
fn embedded_snapshot_is_generated() {
    let snap = Persisted::decode(EMBEDDED_SNAPSHOT).unwrap();
    for id in ["claude-opus-4-5", "claude-opus-4-6"] {
        let e = snap.models.get(id).unwrap();
        assert_eq!((e.input_cost_per_million, e.output_cost_per_million), (5.0, 25.0), "{id}");
    }
    for (id, e) in snap.models.iter() {
        let ok = family_of(id).is_some_and(|f| f.snapshot) && !id.contains('/') && e.id == id && !is_empty_entry(&e);
        assert!(ok, "unexpected snapshot entry {id:?}: {e:?}");
    }
}

/// The snapshot is as build_snapshot writes it: each line read and written
/// again matches.
#[test]
fn embedded_snapshot_reads_and_writes_the_same() {
    let snap = Persisted::decode(EMBEDDED_SNAPSHOT).unwrap();
    let text = String::from_utf8_lossy(EMBEDDED_SNAPSHOT);
    for line in text.lines().filter(|l| l.starts_with("    \"")) {
        let (k, v) = line.trim().trim_end_matches(',').split_once(": ").unwrap();
        let key: String = serde_json::from_str(k).unwrap();
        assert_eq!(snap.models.get(&key).unwrap().to_json(), v, "{key}");
    }
}

/// A cache written before bare ids were first-party only may carry reseller
/// prices; it is ignored until the next sync.
#[test]
fn open_ignores_cache_from_before_first_party_rule() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("model-catalog.json");
    std::fs::write(
        &cache,
        r#"{"source":"synced","synced_at":"2026-11-25T00:00:00Z","models":{"claude-opus-4-5":{"id":"claude-opus-4-5","input_cost_per_million":15,"output_cost_per_million":75}}}"#,
    )
    .unwrap();
    let cat = Catalog::open(Options { cache_path: Some(cache), log: quiet(), ..Options::default() });
    assert_eq!(cat.status().source, SOURCE_SNAPSHOT);
    assert_eq!(cat.lookup("claude-opus-4-5", "").map(|e| e.input_cost_per_million), Some(5.0));
}

/// The cache is written as Go writes it, and read back the same.
#[tokio::test]
async fn cache_file_as_go_writes_it() {
    let srv = reseller_server().await;
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("sub").join("model-catalog.json");
    let (_now, now_fn) = clock("2026-11-25T12:00:00Z");
    let cat = Catalog::open(Options {
        cache_path: Some(cache.clone()),
        models_dev_url: format!("{}/models.dev", srv.url),
        litellm_url: format!("{}/litellm", srv.url),
        now: Some(now_fn),
        log: quiet(),
        ..Options::default()
    });
    cat.sync().await.unwrap();
    let raw = std::fs::read_to_string(&cache).unwrap();
    assert!(
        raw.starts_with(r#"{"version":2,"source":"synced","synced_at":"2026-11-25T12:00:00Z","models":{"#),
        "{raw}"
    );
    assert!(
        raw.contains(r#""anthropic/claude-opus-4-5":{"id":"anthropic/claude-opus-4-5","context_window":200000,"#),
        "{raw}"
    );
    let back = Catalog::open(Options { cache_path: Some(cache), log: quiet(), ..Options::default() });
    assert_eq!(back.lookup("claude-opus-4-5", ""), cat.lookup("claude-opus-4-5", ""));
    assert_eq!(back.status().model_count, cat.status().model_count);
}

/// Entries are found by key whatever their order and case in the file, with
/// the id, capabilities and prices as they are written again.
#[test]
fn a_file_in_any_order() {
    let p = Persisted::decode(
        br#"{"models":{"b/Two":{"id":"b/Two","capabilities":["vision"," Tools","vision"]},
            " ":{"context_window":1},"a-one":{"context_window":5,"input_cost_per_million":-1},"c":{"id":"C","capabilities":null}}}"#,
    )
    .unwrap();
    assert_eq!(
        p.models.iter().map(|(k, e)| (k.to_string(), e.to_json())).collect::<Vec<_>>(),
        [
            ("a-one".into(), r#"{"id":"a-one","context_window":5}"#.into()),
            ("b/two".into(), r#"{"id":"b/Two","capabilities":["tools","vision"]}"#.to_string()),
            ("c".to_string(), r#"{"id":"C"}"#.into()),
        ]
    );
    assert_eq!(p.models.get("c").unwrap().id, "C");
    assert!(p.models.get("C").is_none() && p.models.get("b").is_none());
}

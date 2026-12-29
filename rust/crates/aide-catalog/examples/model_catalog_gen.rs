//! Regenerates the model catalog's snapshot from the live models.dev and
//! LiteLLM catalogs, with the parsing and merge background sync uses (Go's
//! internal/modelcatalog/gen). From the crate's folder:
//!
//! ```text
//! cargo run --example model_catalog_gen -- [-o data/model-catalog.json]
//!     [-models-dev-file FILE] [-litellm-file FILE]
//! ```
//!
//! The -file flags read saved copies instead of fetching. Go's
//! internal/modelcatalog/snapshot.json must then get the same bytes.

use std::process::exit;

use aide_catalog::modelcatalog::{self, DEFAULT_LITELLM_URL, DEFAULT_MODELS_DEV_URL};

fn fail(msg: String) -> ! {
    eprintln!("gen: {msg}");
    exit(1)
}

#[tokio::main]
async fn main() {
    let mut out = "data/model-catalog.json".to_string();
    let (mut md_url, mut ll_url) = (DEFAULT_MODELS_DEV_URL.to_string(), DEFAULT_LITELLM_URL.to_string());
    let (mut md_file, mut ll_file) = (String::new(), String::new());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_else(|| fail(format!("{a} needs a value")));
        match a.trim_start_matches('-') {
            "o" => out = v,
            "models-dev" => md_url = v,
            "litellm" => ll_url = v,
            "models-dev-file" => md_file = v,
            "litellm-file" => ll_file = v,
            _ => fail(format!("unknown flag {a}")),
        }
    }
    async fn load(file: &str, url: &str) -> Result<Vec<u8>, String> {
        if !file.is_empty() {
            return std::fs::read(file).map_err(|e| e.to_string());
        }
        modelcatalog::fetch(url).await
    }
    let md = load(&md_file, &md_url).await.unwrap_or_else(|e| fail(format!("models.dev: {e}")));
    let ll = load(&ll_file, &ll_url).await.unwrap_or_else(|e| fail(format!("litellm: {e}")));
    let now = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second()).unwrap();
    let (data, missing) = modelcatalog::build_snapshot(&md, &ll, now).unwrap_or_else(|e| fail(format!("build: {e}")));
    for id in missing {
        eprintln!("gen: {id} is not in either upstream catalog; left out");
    }
    std::fs::write(&out, data).unwrap_or_else(|e| fail(e.to_string()));
    eprintln!("gen: wrote {out}");
}

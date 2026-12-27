// Changed for Aere Agents.
//! Model prices for the Usage page's cost estimates: fetched from
//! `[usage] price_catalog` (models.dev) when the page is opened, once a day
//! at most, and kept in `cache/model-prices.json` so the app and a
//! restarted daemon have them without asking again.

use loft_config::Paths;
use loft_config::pricing::{Catalog, catalog_file};
use std::time::Duration;

/// The catalog is ~6 MB of JSON.
const MAX_BYTES: u64 = 24 << 20;

/// The prices fetched before.
pub(crate) fn saved(paths: &Paths) -> Option<Catalog> {
    let file = std::fs::File::open(catalog_file(paths)).ok()?;
    serde_json::from_str(&crate::http::limited(file, MAX_BYTES).ok()?).ok()
}

/// Fetch the prices at `url` and keep them.
pub(crate) fn fetch_and_save(paths: &Paths, url: &str) -> anyhow::Result<Catalog> {
    let catalog = fetch(url)?;
    let file = catalog_file(paths);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Whole or not at all: the app may be reading it.
    let new = file.with_extension("new");
    if let Err(err) = std::fs::write(&new, serde_json::to_vec(&catalog)?)
        .and_then(|()| std::fs::rename(&new, &file))
    {
        tracing::warn!(%err, "couldn't save model prices");
    }
    Ok(catalog)
}

fn fetch(url: &str) -> anyhow::Result<Catalog> {
    let text = crate::http::get(url, MAX_BYTES, Duration::from_secs(60))?;
    let json: serde_json::Value = serde_json::from_str(&text)?;
    let catalog = Catalog::from_models_dev(&json, loft_store::now_ms());
    anyhow::ensure!(!catalog.models.is_empty(), "no model prices there");
    Ok(catalog)
}

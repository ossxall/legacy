use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};

use eframe::egui;
use serde::Deserialize;
use serde_json::Value;
use tokio::{sync::watch, time};

use crate::app_log::AppLogger;

const CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogStatus {
    Loading,
    Ready,
    Stale,
    Empty,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogLoadStatus {
    Loading,
    Ready,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceCatalog {
    pub status: CatalogStatus,
    pub symbols: Arc<[String]>,
    pub records: Arc<[SymbolMetadata]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SymbolMetadata {
    #[serde(default)]
    pub rank: Option<u32>,
    pub symbol: String,
    #[serde(default)]
    pub source_data: Option<Value>,
    #[serde(default)]
    pub price_tick_size: Option<String>,
    #[serde(skip)]
    pub raw_payload: Option<Value>,
}

impl SourceCatalog {
    fn unavailable() -> Self {
        Self {
            status: CatalogStatus::Unavailable,
            symbols: Arc::from([]),
            records: Arc::from([]),
        }
    }

    fn empty() -> Self {
        Self {
            status: CatalogStatus::Empty,
            symbols: Arc::from([]),
            records: Arc::from([]),
        }
    }

    fn ready(symbols: Arc<[String]>, records: Arc<[SymbolMetadata]>) -> Self {
        Self {
            status: CatalogStatus::Ready,
            symbols,
            records,
        }
    }

    fn stale(symbols: Arc<[String]>, records: Arc<[SymbolMetadata]>) -> Self {
        Self {
            status: CatalogStatus::Stale,
            symbols,
            records,
        }
    }

    pub fn choice_label(&self, symbol: &str) -> String {
        symbol.to_owned()
    }

    pub fn record_for_choice(&self, symbol: &str) -> Option<&SymbolMetadata> {
        self.records.iter().find(|record| record.symbol == symbol)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SymbolCatalog {
    pub load_status: CatalogLoadStatus,
    pub sources: BTreeMap<String, SourceCatalog>,
}

impl SymbolCatalog {
    pub fn loading() -> Self {
        Self {
            load_status: CatalogLoadStatus::Loading,
            sources: BTreeMap::new(),
        }
    }

    pub fn for_source(&self, source: &str) -> Option<&SourceCatalog> {
        self.sources.get(source)
    }

    pub fn source_ids(&self) -> impl Iterator<Item = &str> {
        self.sources.keys().map(String::as_str)
    }

    pub fn status_for_source(&self, source: &str) -> CatalogStatus {
        self.for_source(source)
            .map(|catalog| catalog.status)
            .unwrap_or_else(|| match self.load_status {
                CatalogLoadStatus::Loading => CatalogStatus::Loading,
                CatalogLoadStatus::Ready | CatalogLoadStatus::Unavailable => {
                    CatalogStatus::Unavailable
                }
            })
    }
}

#[derive(Debug, Deserialize)]
struct SymbolsResponse {
    source: String,
    symbols: Vec<String>,
    #[serde(default)]
    records: Vec<SymbolMetadata>,
}

pub async fn run_catalog_worker(
    endpoint_url: String,
    catalog_tx: watch::Sender<SymbolCatalog>,
    logger: AppLogger,
    egui_ctx: egui::Context,
) {
    let client = reqwest::Client::builder()
        .timeout(CATALOG_REQUEST_TIMEOUT)
        .build()
        .expect("failed to create symbols catalog HTTP client");
    let mut catalog = SymbolCatalog::loading();
    let mut warned = HashSet::new();

    logger.info(None, "Dynamic catalog loading from /symbols started");

    loop {
        let next_catalog = match fetch_catalogs(&client, &endpoint_url).await {
            Ok(sources) => {
                if warned.remove("/symbols") {
                    logger.info(None, "Connection to /symbols restored");
                }
                let mut next_sources = BTreeMap::new();
                for (source, next) in sources {
                    let previous = catalog.for_source(&source);
                    match next.status {
                        CatalogStatus::Ready => {
                            let recovered = warned.remove(&source);
                            let changed = previous.is_none_or(|previous| {
                                previous.symbols != next.symbols || previous.records != next.records
                            });
                            if changed || recovered {
                                logger.info(
                                    None,
                                    format!(
                                        "Catalog {source} loaded: {} symbols",
                                        next.symbols.len()
                                    ),
                                );
                            }
                        }
                        CatalogStatus::Empty => {
                            if warned.insert(source.clone()) {
                                logger.warning(
                                    None,
                                    format!(
                                        "The {source} catalog is empty; check the symbols service"
                                    ),
                                );
                            }
                        }
                        _ => {}
                    }
                    next_sources.insert(source, next);
                }
                SymbolCatalog {
                    load_status: CatalogLoadStatus::Ready,
                    sources: next_sources,
                }
            }
            Err(error) => {
                if warned.insert("/symbols".to_owned()) {
                    logger.warning(None, format!("Could not load /symbols: {error}"));
                }
                SymbolCatalog {
                    load_status: CatalogLoadStatus::Unavailable,
                    sources: catalog
                        .sources
                        .iter()
                        .map(|(source, previous)| {
                            let stale = if previous.symbols.is_empty() {
                                SourceCatalog::unavailable()
                            } else {
                                SourceCatalog::stale(
                                    previous.symbols.clone(),
                                    previous.records.clone(),
                                )
                            };
                            (source.clone(), stale)
                        })
                        .collect(),
                }
            }
        };

        if catalog_tx.send_if_modified(|current| {
            if *current == next_catalog {
                false
            } else {
                *current = next_catalog.clone();
                true
            }
        }) {
            egui_ctx.request_repaint();
        }
        catalog = next_catalog;

        time::sleep(CATALOG_REFRESH_INTERVAL).await;
    }
}

async fn fetch_catalogs(
    client: &reqwest::Client,
    endpoint_url: &str,
) -> Result<BTreeMap<String, SourceCatalog>, String> {
    let response = client
        .get(endpoint_url)
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?;
    let body = response.text().await.map_err(|error| error.to_string())?;
    parse_symbols_catalog(&body)
}

fn parse_symbols_catalog(body: &str) -> Result<BTreeMap<String, SourceCatalog>, String> {
    let payload: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let Value::Object(sources) = payload else {
        return Err("the /symbols response must be an object of sources".to_owned());
    };
    if sources.is_empty() {
        return Err("/symbols returned no catalogs".to_owned());
    }

    let mut catalogs = BTreeMap::new();
    for (source, mut source_payload) in sources {
        if !matches!(
            source.as_str(),
            "binance-futures" | "binance-spot" | "twelvedata"
        ) {
            return Err(format!("unsupported catalog source: {source}"));
        }
        // Twelve Data's feed uses the selected symbol directly; its per-symbol
        // records are not needed by the UI or feed. Drop them before decoding so
        // large catalogs do not create another in-memory copy of every record.
        let preserve_raw_records = source != "twelvedata";
        if !preserve_raw_records && let Value::Object(fields) = &mut source_payload {
            fields.remove("records");
        }
        let response = parse_symbols_value(source_payload, &source, preserve_raw_records)
            .map_err(|error| format!("invalid {source} catalog: {error}"))?;
        let catalog = if response.symbols.is_empty() {
            SourceCatalog::empty()
        } else {
            SourceCatalog::ready(response.symbols.into(), response.records.into())
        };
        catalogs.insert(source.clone(), catalog);
    }
    Ok(catalogs)
}

fn parse_symbols_response(body: &str, expected_source: &str) -> Result<SymbolsResponse, String> {
    let payload: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    parse_symbols_value(payload, expected_source, true)
}

fn parse_symbols_value(
    payload: Value,
    expected_source: &str,
    preserve_raw_records: bool,
) -> Result<SymbolsResponse, String> {
    let raw_records = preserve_raw_records
        .then(|| payload.get("records").and_then(Value::as_array))
        .flatten()
        .map(|records| records.to_vec());
    let mut response: SymbolsResponse =
        serde_json::from_value(payload).map_err(|error| error.to_string())?;
    if response.source != expected_source {
        return Err(format!(
            "the key «{expected_source}» contains the catalog «{}»",
            response.source
        ));
    }

    if let Some(raw_records) = raw_records {
        for (record, raw_record) in response.records.iter_mut().zip(raw_records) {
            record.raw_payload = Some(raw_record);
        }
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::{
        CatalogLoadStatus, CatalogStatus, SymbolCatalog, parse_symbols_catalog,
        parse_symbols_response,
    };
    use std::collections::BTreeMap;

    use serde_json::json;

    #[test]
    fn parses_binance_catalog_and_preserves_provider_order_and_duplicates() {
        let symbols = parse_symbols_response(
            r#"{"source":"binance-futures","count":3,"symbols":["BTCUSDT","ETHUSDT","BTCUSDT"],"records":[{"rank":1,"symbol":"BTCUSDT","price_tick_size":"0.05000000"}]}"#,
            "binance-futures",
        )
        .unwrap();

        assert_eq!(symbols.symbols, ["BTCUSDT", "ETHUSDT", "BTCUSDT"]);
        assert_eq!(
            symbols.records[0].price_tick_size.as_deref(),
            Some("0.05000000")
        );
    }

    #[test]
    fn rejects_a_catalog_for_an_unsupported_source() {
        let error = parse_symbols_response(
            r#"{"source":"other","count":1,"symbols":["btc"]}"#,
            "binance-futures",
        )
        .unwrap_err();

        assert!(error.contains("binance"));
    }

    #[test]
    fn catalogs_start_in_loading_state() {
        let catalog = SymbolCatalog::loading();

        assert_eq!(catalog.load_status, CatalogLoadStatus::Loading);
        assert!(catalog.sources.is_empty());
        assert!(catalog.for_source("binance-futures").is_none());
        assert_eq!(
            catalog.status_for_source("binance-futures"),
            CatalogStatus::Loading
        );
    }

    #[test]
    fn missing_sources_are_unavailable_after_the_initial_load() {
        let catalog = SymbolCatalog {
            load_status: CatalogLoadStatus::Ready,
            sources: BTreeMap::new(),
        };

        assert_eq!(
            catalog.status_for_source("binance-futures"),
            CatalogStatus::Unavailable
        );
    }

    #[test]
    fn parses_every_catalog_returned_by_the_symbols_endpoint() {
        let catalogs = parse_symbols_catalog(
            r#"{
                "binance-futures":{"source":"binance-futures","count":1,"symbols":["BTCUSDT"]},
                "binance-spot":{"source":"binance-spot","count":1,"symbols":["BTCUSDC"]},
                "twelvedata":{
                    "source":"twelvedata",
                    "count":3,
                    "symbols":["AAPL","BTC/USD","EUR/USD"],
                    "records":[
                        {"rank":1,"symbol":"AAPL","source_data":null},
                        {"rank":2,"symbol":"BTC/USD","source_data":null},
                        {"rank":3,"symbol":"EUR/USD","source_data":null}
                    ]
                }
            }"#,
        )
        .unwrap();

        assert_eq!(catalogs["binance-futures"].symbols.as_ref(), ["BTCUSDT"]);
        assert_eq!(catalogs["binance-spot"].symbols.as_ref(), ["BTCUSDC"]);
        assert_eq!(
            catalogs["twelvedata"].symbols.as_ref(),
            ["AAPL", "BTC/USD", "EUR/USD"]
        );
        assert!(catalogs["twelvedata"].records.is_empty());
    }

    #[test]
    fn rejects_an_aggregate_catalog_with_a_mismatched_source_key() {
        let error = parse_symbols_catalog(
            r#"{"binance-spot":{"source":"binance-futures","count":1,"symbols":["BTCUSDT"]}}"#,
        )
        .unwrap_err();

        assert!(error.contains("binance-spot"));
    }

    #[test]
    fn rejects_aggregate_catalogs_from_unsupported_sources() {
        let error =
            parse_symbols_catalog(r#"{"other":{"source":"other","count":1,"symbols":["ABC"]}}"#)
                .unwrap_err();

        assert!(error.contains("unsupported catalog source"));
    }

    #[test]
    fn preserves_symbol_metadata_for_later_market_requests() {
        let response = parse_symbols_response(
            r#"{"source":"binance-spot","count":1,"symbols":["BTCUSDT"],"records":[{"rank":1,"symbol":"BTCUSDT","price_tick_size":"0.01","source_data":{"feed":{"volume":"123"}},"future_field":true}],"updated_at":"2026-12-02T00:00:00+00:00","service_metadata":{"version":1}}"#,
            "binance-spot",
        )
        .unwrap();

        assert_eq!(response.records.len(), 1);
        assert_eq!(response.records[0].rank, Some(1));
        assert_eq!(response.records[0].price_tick_size.as_deref(), Some("0.01"));
        assert_eq!(
            response.records[0].source_data,
            Some(json!({"feed": {"volume": "123"}}))
        );
        assert_eq!(
            response.records[0].raw_payload.as_ref().unwrap()["future_field"],
            true
        );
    }
}

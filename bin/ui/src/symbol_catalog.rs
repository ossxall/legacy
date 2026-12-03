use std::{collections::HashSet, sync::Arc, time::Duration};

use eframe::egui;
use serde::Deserialize;
use serde_json::Value;
use tokio::{sync::watch, time};

use crate::app_log::AppLogger;

const CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogStatus {
    Loading,
    Ready,
    Stale,
    Empty,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceCatalog {
    pub status: CatalogStatus,
    pub symbols: Arc<[String]>,
    pub records: Arc<[SymbolMetadata]>,
    pub response_payload: Option<Arc<Value>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct SymbolMetadata {
    #[serde(default)]
    pub rank: Option<u32>,
    pub symbol: String,
    #[serde(default)]
    pub market_cap: Option<f64>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub network: Option<String>,
    #[serde(default)]
    pub pool_address: Option<String>,
    #[serde(default)]
    pub source_data: Option<Value>,
    #[serde(skip)]
    pub raw_payload: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolChoice {
    pub symbol: String,
    pub provider_id: Option<String>,
}

impl SourceCatalog {
    fn loading() -> Self {
        Self {
            status: CatalogStatus::Loading,
            symbols: Arc::from([]),
            records: Arc::from([]),
            response_payload: None,
        }
    }

    fn unavailable() -> Self {
        Self {
            status: CatalogStatus::Unavailable,
            symbols: Arc::from([]),
            records: Arc::from([]),
            response_payload: None,
        }
    }

    fn empty(response_payload: Arc<Value>) -> Self {
        Self {
            status: CatalogStatus::Empty,
            symbols: Arc::from([]),
            records: Arc::from([]),
            response_payload: Some(response_payload),
        }
    }

    fn ready(
        symbols: Arc<[String]>,
        records: Arc<[SymbolMetadata]>,
        response_payload: Arc<Value>,
    ) -> Self {
        Self {
            status: CatalogStatus::Ready,
            symbols,
            records,
            response_payload: Some(response_payload),
        }
    }

    fn stale(
        symbols: Arc<[String]>,
        records: Arc<[SymbolMetadata]>,
        response_payload: Option<Arc<Value>>,
    ) -> Self {
        Self {
            status: CatalogStatus::Stale,
            symbols,
            records,
            response_payload,
        }
    }

    pub fn choices(&self) -> Vec<SymbolChoice> {
        self.symbols
            .iter()
            .enumerate()
            .map(|(index, symbol)| {
                let provider_id = self
                    .records
                    .get(index)
                    .filter(|record| record.symbol == *symbol)
                    .and_then(|record| record.provider_id.clone());
                SymbolChoice {
                    symbol: symbol.clone(),
                    provider_id,
                }
            })
            .collect()
    }

    pub fn choice_label(&self, choice: &SymbolChoice) -> String {
        let duplicate_count = self
            .symbols
            .iter()
            .filter(|symbol| symbol.as_str() == choice.symbol)
            .count();
        if duplicate_count > 1 {
            format!(
                "{} · {}",
                choice.symbol,
                choice.provider_id.as_deref().unwrap_or("sin provider_id")
            )
        } else {
            choice.symbol.clone()
        }
    }

    pub fn record_for_choice(
        &self,
        symbol: &str,
        provider_id: Option<&str>,
    ) -> Option<&SymbolMetadata> {
        if let Some(provider_id) = provider_id {
            return self.records.iter().find(|record| {
                record.symbol == symbol && record.provider_id.as_deref() == Some(provider_id)
            });
        }

        self.records
            .iter()
            .find(|record| {
                record.symbol == symbol && record.network.is_some() && record.pool_address.is_some()
            })
            .or_else(|| self.records.iter().find(|record| record.symbol == symbol))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SymbolCatalog {
    pub binance: SourceCatalog,
    pub coingecko: SourceCatalog,
}

impl SymbolCatalog {
    pub fn loading() -> Self {
        Self {
            binance: SourceCatalog::loading(),
            coingecko: SourceCatalog::loading(),
        }
    }

    pub fn for_source(&self, source: &str) -> Option<&SourceCatalog> {
        match source {
            "binance" => Some(&self.binance),
            "coingecko" => Some(&self.coingecko),
            _ => None,
        }
    }

    fn set_source(&mut self, source: &str, catalog: SourceCatalog) {
        match source {
            "binance" => self.binance = catalog,
            "coingecko" => self.coingecko = catalog,
            _ => {}
        }
    }
}

#[derive(Debug, Deserialize)]
struct SymbolsResponse {
    source: String,
    symbols: Vec<String>,
    #[serde(default)]
    records: Vec<SymbolMetadata>,
    #[serde(skip)]
    payload: Value,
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

    logger.info(None, "Carga de catálogos Binance y CoinGecko iniciada");

    loop {
        for source in ["binance", "coingecko"] {
            let previous = catalog
                .for_source(source)
                .expect("catalog source is supported")
                .clone();
            let next = match fetch_symbols(&client, &endpoint_url, source).await {
                Ok(response) if !response.symbols.is_empty() => {
                    let response_payload = Arc::new(response.payload.clone());
                    let symbols: Arc<[String]> = response.symbols.into();
                    let records: Arc<[SymbolMetadata]> = response.records.into();
                    let recovered = warned.remove(source);
                    if previous.symbols.as_ref() != symbols.as_ref()
                        || previous.records.as_ref() != records.as_ref()
                        || recovered
                    {
                        let pool_count = records
                            .iter()
                            .filter(|record| {
                                record.network.is_some() && record.pool_address.is_some()
                            })
                            .count();
                        let message = if source == "coingecko" {
                            format!(
                                "Catálogo {source} cargado: {} símbolos, {pool_count} con pool",
                                symbols.len()
                            )
                        } else {
                            format!("Catálogo {source} cargado: {} símbolos", symbols.len())
                        };
                        logger.info(None, message);
                    }
                    SourceCatalog::ready(symbols, records, response_payload)
                }
                Ok(response) => {
                    if warned.insert(source) {
                        logger.warning(
                            None,
                            format!("El catálogo de {source} está vacío; revisa su configuración en symbols"),
                        );
                    }
                    SourceCatalog::empty(Arc::new(response.payload))
                }
                Err(error) => {
                    if warned.insert(source) {
                        logger.warning(
                            None,
                            format!("No se pudo cargar el catálogo {source}: {error}"),
                        );
                    }
                    if previous.symbols.is_empty() {
                        SourceCatalog::unavailable()
                    } else {
                        SourceCatalog::stale(
                            previous.symbols,
                            previous.records,
                            previous.response_payload,
                        )
                    }
                }
            };

            catalog.set_source(source, next);
            if catalog_tx.send_if_modified(|current| {
                if *current == catalog {
                    false
                } else {
                    *current = catalog.clone();
                    true
                }
            }) {
                egui_ctx.request_repaint();
            }
        }

        time::sleep(CATALOG_REFRESH_INTERVAL).await;
    }
}

async fn fetch_symbols(
    client: &reqwest::Client,
    endpoint_url: &str,
    source: &str,
) -> Result<SymbolsResponse, String> {
    let response = client
        .get(endpoint_url)
        .query(&[("source", source)])
        .send()
        .await
        .map_err(|error| error.to_string())?
        .error_for_status()
        .map_err(|error| error.to_string())?;
    let body = response.text().await.map_err(|error| error.to_string())?;
    parse_symbols_response(&body, source)
}

fn parse_symbols_response(body: &str, expected_source: &str) -> Result<SymbolsResponse, String> {
    let payload: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let mut response: SymbolsResponse =
        serde_json::from_value(payload.clone()).map_err(|error| error.to_string())?;
    if response.source != expected_source {
        return Err(format!(
            "el endpoint devolvió la fuente «{}» en lugar de «{expected_source}»",
            response.source,
        ));
    }

    if let Some(raw_records) = payload.get("records").and_then(Value::as_array) {
        for (record, raw_record) in response.records.iter_mut().zip(raw_records) {
            record.raw_payload = Some(raw_record.clone());
        }
    }
    response.payload = payload;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::{CatalogStatus, SymbolCatalog, parse_symbols_response};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn parses_binance_catalog_and_preserves_provider_order_and_duplicates() {
        let symbols = parse_symbols_response(
            r#"{"source":"binance","count":3,"symbols":["BTCUSDT","ETHUSDT","BTCUSDT"]}"#,
            "binance",
        )
        .unwrap();

        assert_eq!(symbols.symbols, ["BTCUSDT", "ETHUSDT", "BTCUSDT"]);
    }

    #[test]
    fn rejects_a_catalog_for_an_unsupported_source() {
        let error = parse_symbols_response(
            r#"{"source":"coingecko","count":1,"symbols":["btc"]}"#,
            "binance",
        )
        .unwrap_err();

        assert!(error.contains("binance"));
    }

    #[test]
    fn catalogs_start_in_loading_state() {
        let catalog = SymbolCatalog::loading();

        assert_eq!(catalog.binance.status, CatalogStatus::Loading);
        assert!(catalog.binance.symbols.is_empty());
        assert!(catalog.binance.records.is_empty());
        assert_eq!(catalog.coingecko.status, CatalogStatus::Loading);
        assert!(catalog.coingecko.symbols.is_empty());
        assert!(catalog.coingecko.records.is_empty());
    }

    #[test]
    fn parses_coingecko_catalog_as_an_independent_source() {
        let symbols = parse_symbols_response(
            r#"{"source":"coingecko","count":3,"symbols":["WETHUSDC","BTCUSDC","WETHUSDC"]}"#,
            "coingecko",
        )
        .unwrap();

        assert_eq!(symbols.symbols, ["WETHUSDC", "BTCUSDC", "WETHUSDC"]);
    }

    #[test]
    fn preserves_symbols_exactly_as_returned_by_the_service() {
        let response = parse_symbols_response(
            r#"{"source":"coingecko","count":1,"symbols":["FIGR_HELOC"]}"#,
            "coingecko",
        )
        .unwrap();

        assert_eq!(response.symbols, ["FIGR_HELOC"]);
    }

    #[test]
    fn parses_coingecko_pool_metadata_for_later_market_requests() {
        let response = parse_symbols_response(
            r#"{"source":"coingecko","count":1,"symbols":["WETHUSDC"],"records":[{"rank":1,"symbol":"WETHUSDC","market_cap":123.5,"provider_id":"wrapped-ether","network":"eth","pool_address":"0x1234","source_data":{"coingecko_market":{"current_price":1.5},"coingecko_pools":{"data":[{"id":"eth_0x1234"}]}},"provider_metadata":{"future_field":true}}],"requested_top_n":100,"updated_at":"2026-12-02T00:00:00+00:00","service_metadata":{"version":1}}"#,
            "coingecko",
        )
        .unwrap();

        assert_eq!(response.records.len(), 1);
        assert_eq!(
            response.records[0].provider_id.as_deref(),
            Some("wrapped-ether")
        );
        assert_eq!(response.records[0].network.as_deref(), Some("eth"));
        assert_eq!(response.records[0].pool_address.as_deref(), Some("0x1234"));
        assert_eq!(response.records[0].rank, Some(1));
        assert_eq!(response.records[0].market_cap, Some(123.5));
        assert_eq!(
            response.records[0].source_data,
            Some(json!({
                "coingecko_market": {"current_price": 1.5},
                "coingecko_pools": {"data": [{"id": "eth_0x1234"}]}
            }))
        );
        assert_eq!(
            response.records[0].raw_payload.as_ref().unwrap()["provider_metadata"],
            json!({"future_field": true})
        );
        assert_eq!(
            response.payload["records"][0]["source_data"],
            response.records[0].source_data.clone().unwrap()
        );
        assert_eq!(
            response.payload["records"][0]["provider_metadata"],
            json!({"future_field": true})
        );
        assert_eq!(response.payload["service_metadata"], json!({"version": 1}));
        assert_eq!(response.payload["count"], 1);
        assert_eq!(response.payload["requested_top_n"], 100);
        assert_eq!(response.payload["updated_at"], "2026-12-02T00:00:00+00:00");
    }

    #[test]
    fn duplicate_tickers_are_labeled_and_selected_by_provider_id() {
        let catalog = super::SourceCatalog::ready(
            vec!["DUP".to_owned(), "DUP".to_owned()].into(),
            vec![
                super::SymbolMetadata {
                    rank: Some(1),
                    symbol: "DUP".to_owned(),
                    market_cap: None,
                    provider_id: Some("first-coin".to_owned()),
                    network: None,
                    pool_address: None,
                    source_data: None,
                    raw_payload: None,
                },
                super::SymbolMetadata {
                    rank: Some(2),
                    symbol: "DUP".to_owned(),
                    market_cap: None,
                    provider_id: Some("second-coin".to_owned()),
                    network: Some("eth".to_owned()),
                    pool_address: Some("0x1234".to_owned()),
                    source_data: None,
                    raw_payload: None,
                },
            ]
            .into(),
            Arc::new(json!({})),
        );

        let choices = catalog.choices();
        assert_eq!(choices.len(), 2);
        assert_eq!(catalog.choice_label(&choices[0]), "DUP · first-coin");
        assert_eq!(catalog.choice_label(&choices[1]), "DUP · second-coin");
        assert_eq!(
            catalog
                .record_for_choice("DUP", Some("first-coin"))
                .and_then(|record| record.provider_id.as_deref()),
            Some("first-coin")
        );
        assert_eq!(
            catalog
                .record_for_choice("DUP", Some("second-coin"))
                .and_then(|record| record.provider_id.as_deref()),
            Some("second-coin")
        );
    }
}

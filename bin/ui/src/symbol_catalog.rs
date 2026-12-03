use std::{collections::HashSet, sync::Arc, time::Duration};

use eframe::egui;
use serde::Deserialize;
use tokio::{sync::watch, time};

use crate::app_log::AppLogger;

const CATALOG_REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const CATALOG_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogStatus {
    Loading,
    Ready,
    Stale,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCatalog {
    pub status: CatalogStatus,
    pub symbols: Arc<[String]>,
}

impl SourceCatalog {
    fn loading() -> Self {
        Self {
            status: CatalogStatus::Loading,
            symbols: Arc::from([]),
        }
    }

    fn unavailable() -> Self {
        Self {
            status: CatalogStatus::Unavailable,
            symbols: Arc::from([]),
        }
    }

    fn ready(symbols: Arc<[String]>) -> Self {
        Self {
            status: CatalogStatus::Ready,
            symbols,
        }
    }

    fn stale(symbols: Arc<[String]>) -> Self {
        Self {
            status: CatalogStatus::Stale,
            symbols,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Deserialize)]
struct SymbolsResponse {
    source: String,
    symbols: Vec<String>,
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
                Ok(symbols) if !symbols.is_empty() => {
                    let symbols: Arc<[String]> = symbols.into();
                    let recovered = warned.remove(source);
                    if previous.symbols.as_ref() != symbols.as_ref() || recovered {
                        logger.info(
                            None,
                            format!(
                                "Catálogo {source} cargado: {} símbolos",
                                symbols.len()
                            ),
                        );
                    }
                    SourceCatalog::ready(symbols)
                }
                Ok(_) => {
                    if warned.insert(source) {
                        logger.warning(
                            None,
                            format!("El endpoint de symbols aún no tiene datos para {source}; reintentando"),
                        );
                    }
                    if previous.symbols.is_empty() {
                        SourceCatalog::unavailable()
                    } else {
                        SourceCatalog::stale(previous.symbols)
                    }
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
                        SourceCatalog::stale(previous.symbols)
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
) -> Result<Vec<String>, String> {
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

fn parse_symbols_response(body: &str, expected_source: &str) -> Result<Vec<String>, String> {
    let response: SymbolsResponse =
        serde_json::from_str(body).map_err(|error| error.to_string())?;
    if response.source != expected_source {
        return Err(format!(
            "el endpoint devolvió la fuente «{}» en lugar de «{expected_source}»",
            response.source,
        ));
    }

    Ok(response.symbols)
}

#[cfg(test)]
mod tests {
    use super::{CatalogStatus, SymbolCatalog, parse_symbols_response};

    #[test]
    fn parses_binance_catalog_and_preserves_provider_order_and_duplicates() {
        let symbols = parse_symbols_response(
            r#"{"source":"binance","count":3,"symbols":["BTCUSDT","ETHUSDT","BTCUSDT"]}"#,
            "binance",
        )
        .unwrap();

        assert_eq!(symbols, ["BTCUSDT", "ETHUSDT", "BTCUSDT"]);
    }

    #[test]
    fn rejects_a_catalog_for_an_unsupported_source() {
        let error =
            parse_symbols_response(r#"{"source":"coingecko","count":1,"symbols":["btc"]}"#, "binance")
                .unwrap_err();

        assert!(error.contains("binance"));
    }

    #[test]
    fn catalogs_start_in_loading_state() {
        let catalog = SymbolCatalog::loading();

        assert_eq!(catalog.binance.status, CatalogStatus::Loading);
        assert!(catalog.binance.symbols.is_empty());
        assert_eq!(catalog.coingecko.status, CatalogStatus::Loading);
        assert!(catalog.coingecko.symbols.is_empty());
    }

    #[test]
    fn parses_coingecko_catalog_as_an_independent_source() {
        let symbols = parse_symbols_response(
            r#"{"source":"coingecko","count":3,"symbols":["btc","eth","btc"]}"#,
            "coingecko",
        )
        .unwrap();

        assert_eq!(symbols, ["btc", "eth", "btc"]);
    }
}

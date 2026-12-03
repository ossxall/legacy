use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::{
    collections::HashMap,
    env, fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

const PROJECT_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env");
const LOCAL_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env");
const LOCAL_DEV_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env.dev");

#[derive(Clone)]
pub struct Config {
    pub address: SocketAddr,
    pub rest_timeout: Duration,
    pub ws_connect_timeout: Duration,
    pub rest_poll_interval: Duration,
    pub log_level: String,
    pub twelve_data_api_key: Option<String>,
    pub coingecko: Option<CoinGeckoConfig>,
}

#[derive(Clone, Copy)]
pub enum CoinGeckoApiPlan {
    Demo,
    Pro,
}

#[derive(Clone)]
pub struct CoinGeckoConfig {
    pub api_key: String,
    pub api_plan: CoinGeckoApiPlan,
    pub pools: HashMap<String, CoinGeckoPool>,
    pub poll_interval: Duration,
    pub request_gate: Arc<Mutex<Option<Instant>>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CoinGeckoPool {
    pub network: String,
    pub pool_address: String,
    #[allow(dead_code)]
    #[serde(default)]
    pub provider_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum CoinGeckoTarget {
    Pool(CoinGeckoPool),
    CoinId(String),
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let local_env = load_local_env()?;
        let host: IpAddr = env_value("MARKET_STATUS_HOST", "0.0.0.0", &local_env)?
            .trim()
            .parse()
            .context("MARKET_STATUS_HOST must be an IP address")?;
        let port = env_value("MARKET_STATUS_PORT", "8789", &local_env)?
            .parse::<u16>()
            .context("MARKET_STATUS_PORT must be an integer from 1 to 65535")?;
        ensure!(port != 0, "MARKET_STATUS_PORT must be greater than zero");

        let rest_timeout = seconds("MARKET_REST_TIMEOUT", "20", &local_env)?;
        let ws_connect_timeout = seconds("MARKET_WS_CONNECT_TIMEOUT", "10", &local_env)?;
        let rest_poll_interval = seconds("MARKET_REST_POLL_INTERVAL", "60", &local_env)?;
        let log_level = env_value("MARKET_LOG_LEVEL", "info", &local_env)?
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            log_level.as_str(),
            "trace" | "debug" | "info" | "warn" | "error"
        ) {
            bail!("MARKET_LOG_LEVEL must be trace, debug, info, warn, or error");
        }

        let twelve_data_api_key = optional_value(
            "MARKET_TWELVEDATA_API_KEY",
            "FEED_TWELVEDATA_API_KEY",
            &local_env,
        )?;
        let cg_api_key = optional_value(
            "MARKET_COINGECKO_API_KEY",
            "FEED_COINGECKO_API_KEY",
            &local_env,
        )?;
        let cg_pools = env_value("MARKET_COINGECKO_POOLS", "", &local_env)?;
        let cg_pools = (!cg_pools.trim().is_empty()).then_some(cg_pools);
        let cg_network = optional_value(
            "MARKET_COINGECKO_NETWORK",
            "FEED_COINGECKO_NETWORK",
            &local_env,
        )?;
        let cg_pool = optional_value(
            "MARKET_COINGECKO_POOL_ADDRESS",
            "FEED_COINGECKO_POOL_ADDRESS",
            &local_env,
        )?;
        let cg_symbol =
            env_value_with_legacy("MARKET_COINGECKO_SYMBOL", "FEED_SYMBOL", "", &local_env)?;
        let coingecko = match cg_api_key {
            Some(api_key) => {
                let plan = env_value_with_legacy(
                    "MARKET_COINGECKO_API_PLAN",
                    "FEED_COINGECKO_API_PLAN",
                    "demo",
                    &local_env,
                )?
                .trim()
                .to_ascii_lowercase();
                let api_plan = match plan.as_str() {
                    "demo" => CoinGeckoApiPlan::Demo,
                    "pro" => CoinGeckoApiPlan::Pro,
                    _ => bail!("MARKET_COINGECKO_API_PLAN must be demo or pro"),
                };
                let mut pools = match cg_pools.as_deref() {
                    Some(pools) => serde_json::from_str::<HashMap<String, CoinGeckoPool>>(pools)
                        .context(
                            "MARKET_COINGECKO_POOLS must map symbols to network/pool objects",
                        )?,
                    None => HashMap::new(),
                };
                ensure!(
                    cg_network.is_some() == cg_pool.is_some(),
                    "MARKET_COINGECKO_NETWORK and MARKET_COINGECKO_POOL_ADDRESS must be configured together"
                );
                if let (Some(network), Some(pool_address)) = (cg_network, cg_pool) {
                    let symbol = cg_symbol.trim().to_owned();
                    ensure!(
                        !symbol.is_empty(),
                        "MARKET_COINGECKO_SYMBOL is required with NETWORK and POOL_ADDRESS"
                    );
                    pools.insert(
                        symbol,
                        CoinGeckoPool {
                            network: network.trim().to_ascii_lowercase(),
                            pool_address: pool_address.trim().to_string(),
                            provider_id: None,
                        },
                    );
                }
                for (symbol, pool) in &pools {
                    let symbol = symbol.trim();
                    ensure!(
                        (2..=30).contains(&symbol.len())
                            && symbol.bytes().all(|byte| {
                                byte.is_ascii_alphabetic()
                                    || byte.is_ascii_digit()
                                    || matches!(byte, b'/' | b'.' | b'-' | b'_')
                            }),
                        "MARKET_COINGECKO_POOLS contains an invalid symbol"
                    );
                    ensure!(
                        !pool.network.is_empty()
                            && pool.network.bytes().all(|byte| {
                                byte.is_ascii_lowercase()
                                    || byte.is_ascii_digit()
                                    || matches!(byte, b'-' | b'_')
                            }),
                        "CoinGecko pool network must be a lowercase network ID"
                    );
                    ensure!(
                        (2..=128).contains(&pool.pool_address.len())
                            && pool.pool_address.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                            }),
                        "CoinGecko pool address must be valid"
                    );
                }
                let pools = pools
                    .into_iter()
                    .map(|(symbol, pool)| (symbol.trim().to_owned(), pool))
                    .collect();
                let poll_interval = seconds("MARKET_COINGECKO_POLL_INTERVAL", "10", &local_env)?;
                ensure!(
                    poll_interval >= Duration::from_secs(5),
                    "MARKET_COINGECKO_POLL_INTERVAL must be at least 5 seconds"
                );
                Some(CoinGeckoConfig {
                    api_key,
                    api_plan,
                    pools,
                    poll_interval,
                    request_gate: Arc::new(Mutex::new(None)),
                })
            }
            None => None,
        };

        Ok(Self {
            address: SocketAddr::new(host, port),
            rest_timeout,
            ws_connect_timeout,
            rest_poll_interval,
            log_level,
            twelve_data_api_key,
            coingecko,
        })
    }
}

fn seconds(name: &str, default: &str, local_env: &HashMap<String, String>) -> Result<Duration> {
    let value = env_value(name, default, local_env)?
        .parse::<u64>()
        .with_context(|| format!("{name} must be a positive integer"))?;
    ensure!(value > 0, "{name} must be greater than zero");
    Ok(Duration::from_secs(value))
}

fn env_value(name: &str, default: &str, local_env: &HashMap<String, String>) -> Result<String> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(local_env
            .get(name)
            .cloned()
            .unwrap_or_else(|| default.to_string())),
        Err(env::VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8"),
    }
}

fn env_value_with_legacy(
    name: &str,
    legacy_name: &str,
    default: &str,
    local_env: &HashMap<String, String>,
) -> Result<String> {
    match env::var(name) {
        Ok(_) | Err(env::VarError::NotUnicode(_)) => env_value(name, default, local_env),
        Err(env::VarError::NotPresent) if local_env.contains_key(name) => {
            env_value(name, default, local_env)
        }
        Err(env::VarError::NotPresent) => env_value(legacy_name, default, local_env),
    }
}

fn optional_value(
    name: &str,
    legacy_name: &str,
    local_env: &HashMap<String, String>,
) -> Result<Option<String>> {
    let value = env_value_with_legacy(name, legacy_name, "", local_env)?;
    let value = value.trim().to_string();
    Ok((!value.is_empty()).then_some(value))
}

fn load_local_env() -> Result<HashMap<String, String>> {
    let mut values = HashMap::new();
    for path in [
        Path::new(PROJECT_ENV_FILE),
        Path::new(LOCAL_ENV_FILE),
        Path::new(LOCAL_DEV_ENV_FILE),
    ] {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("could not read {}", path.display()));
            }
        };
        for (name, value) in
            parse_env_contents(&contents).with_context(|| format!("invalid {}", path.display()))?
        {
            values.insert(name, value);
        }
    }
    Ok(values)
}

fn parse_env_contents(contents: &str) -> Result<HashMap<String, String>> {
    let mut values = HashMap::new();
    for (index, line) in contents.lines().enumerate() {
        let mut line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }
        let Some((name, raw_value)) = line.split_once('=') else {
            bail!("line {} must use KEY=value syntax", index + 1);
        };
        let name = name.trim();
        if name.is_empty()
            || !name.bytes().enumerate().all(|(position, byte)| {
                if position == 0 {
                    byte.is_ascii_alphabetic() || byte == b'_'
                } else {
                    byte.is_ascii_alphanumeric() || byte == b'_'
                }
            })
        {
            bail!("line {} contains an invalid variable name", index + 1);
        }

        let raw_value = raw_value.trim();
        let value = match raw_value.as_bytes().first() {
            Some(b'"' | b'\'') => {
                let quote = raw_value.as_bytes()[0] as char;
                if raw_value.len() < 2 || !raw_value.ends_with(quote) {
                    bail!("line {} has an unterminated quoted value", index + 1);
                }
                raw_value[1..raw_value.len() - 1].to_string()
            }
            _ => raw_value
                .split_once(" #")
                .map_or(raw_value, |(value, _)| value)
                .trim()
                .to_string(),
        };
        values.entry(name.to_string()).or_insert(value);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn default_listener_binds_all_interfaces_on_market_port() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8789);
        assert_eq!(address.to_string(), "0.0.0.0:8789");
    }

    #[test]
    fn supports_dotenv_assignments_and_comments() {
        let values = parse_env_contents(
            r#"
# local market settings
MARKET_STATUS_PORT=8789 # HTTP and WebSocket
export MARKET_COINGECKO_API_PLAN='demo'
MARKET_COINGECKO_POOL_ADDRESS="pool address"
"#,
        )
        .unwrap();
        assert_eq!(values["MARKET_STATUS_PORT"], "8789");
        assert_eq!(values["MARKET_COINGECKO_API_PLAN"], "demo");
        assert_eq!(values["MARKET_COINGECKO_POOL_ADDRESS"], "pool address");
    }
}

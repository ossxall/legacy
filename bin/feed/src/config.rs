use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDate, TimeZone, Utc};
use std::{
    collections::HashMap,
    env, fs,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
};

const PROJECT_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env");
const LOCAL_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env");
const LOCAL_DEV_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env.dev");

#[derive(Clone)]
pub struct Config {
    pub source: String,
    pub symbol: String,
    pub db_path: PathBuf,
    pub start_time_ms: i64,
    pub address: SocketAddr,
    pub rest_repair_interval_secs: u64,
    pub rest_timeout_secs: u64,
    pub ws_connect_timeout_secs: u64,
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
    pub network: String,
    pub pool_address: String,
    pub poll_interval_secs: u64,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let local_env = load_local_env()?;
        let source = env_value("FEED_SOURCE", "binance", &local_env)?
            .trim()
            .to_ascii_lowercase();
        ensure!(
            !source.is_empty()
                && source
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
            "FEED_SOURCE must be a lowercase source identifier"
        );

        let symbol = env_value("FEED_SYMBOL", "BTCUSDT", &local_env)?
            .trim()
            .to_ascii_uppercase();
        ensure!(
            (2..=30).contains(&symbol.len())
                && symbol.bytes().all(|byte| {
                    byte.is_ascii_uppercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'/' | b'.' | b'-')
                }),
            "FEED_SYMBOL must contain 2-30 uppercase ASCII letters, digits, '/', '.' or '-'"
        );

        let start_date = env_value("FEED_START_DATE", "2026-11-01", &local_env)?;
        let start_date = NaiveDate::parse_from_str(start_date.trim(), "%Y-%m-%d")
            .context("FEED_START_DATE must use YYYY-MM-DD")?;
        let start_time_ms = Utc
            .from_utc_datetime(
                &start_date
                    .and_hms_opt(0, 0, 0)
                    .context("FEED_START_DATE is outside the supported range")?,
            )
            .timestamp_millis();

        let host: IpAddr = env_value("FEED_STATUS_HOST", "0.0.0.0", &local_env)?
            .trim()
            .parse()
            .context("FEED_STATUS_HOST must be an IP address")?;
        let port = env_value("FEED_STATUS_PORT", "8788", &local_env)?
            .parse::<u16>()
            .context("FEED_STATUS_PORT must be an integer from 1 to 65535")?;
        ensure!(port != 0, "FEED_STATUS_PORT must be greater than zero");

        let rest_repair_interval_secs = env_value("FEED_REST_REPAIR_INTERVAL", "60", &local_env)?
            .parse::<u64>()
            .context("FEED_REST_REPAIR_INTERVAL must be a positive integer")?;
        ensure!(
            rest_repair_interval_secs >= 5,
            "FEED_REST_REPAIR_INTERVAL must be at least 5 seconds"
        );

        let rest_timeout_secs = env_value("FEED_REST_TIMEOUT", "20", &local_env)?
            .parse::<u64>()
            .context("FEED_REST_TIMEOUT must be a positive integer")?;
        ensure!(
            rest_timeout_secs > 0,
            "FEED_REST_TIMEOUT must be greater than zero"
        );

        let ws_connect_timeout_secs = env_value("FEED_WS_CONNECT_TIMEOUT", "10", &local_env)?
            .parse::<u64>()
            .context("FEED_WS_CONNECT_TIMEOUT must be a positive integer")?;
        ensure!(
            ws_connect_timeout_secs > 0,
            "FEED_WS_CONNECT_TIMEOUT must be greater than zero"
        );

        let configured_db_path =
            PathBuf::from(env_value("FEED_DB_PATH", "data/feed.db", &local_env)?);
        let db_path = if configured_db_path.is_absolute() {
            configured_db_path
        } else {
            Path::new(env!("CARGO_MANIFEST_DIR")).join(configured_db_path)
        };
        ensure!(
            !db_path.as_os_str().is_empty(),
            "FEED_DB_PATH cannot be empty"
        );

        let log_level = env_value("FEED_LOG_LEVEL", "info", &local_env)?
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            log_level.as_str(),
            "trace" | "debug" | "info" | "warn" | "error"
        ) {
            bail!("FEED_LOG_LEVEL must be trace, debug, info, warn, or error");
        }

        let twelve_data_api_key = env_value("FEED_TWELVEDATA_API_KEY", "", &local_env)?
            .trim()
            .to_string();
        let twelve_data_api_key = if source == "twelvedata" {
            ensure!(
                !twelve_data_api_key.is_empty(),
                "FEED_TWELVEDATA_API_KEY is required when FEED_SOURCE=twelvedata"
            );
            Some(twelve_data_api_key)
        } else {
            None
        };

        let coingecko = if source == "coingecko" {
            let api_key = env_value("FEED_COINGECKO_API_KEY", "", &local_env)?;
            let api_key = api_key.trim();
            ensure!(
                !api_key.is_empty(),
                "FEED_COINGECKO_API_KEY is required when FEED_SOURCE=coingecko"
            );

            let plan = env_value("FEED_COINGECKO_API_PLAN", "demo", &local_env)?
                .trim()
                .to_ascii_lowercase();
            let api_plan = match plan.as_str() {
                "demo" => CoinGeckoApiPlan::Demo,
                "pro" => CoinGeckoApiPlan::Pro,
                _ => bail!("FEED_COINGECKO_API_PLAN must be demo or pro"),
            };

            let network = env_value("FEED_COINGECKO_NETWORK", "", &local_env)?
                .trim()
                .to_ascii_lowercase();
            ensure!(
                !network.is_empty()
                    && network.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || matches!(byte, b'-' | b'_')
                    }),
                "FEED_COINGECKO_NETWORK must be a CoinGecko network ID"
            );

            let pool_address = env_value("FEED_COINGECKO_POOL_ADDRESS", "", &local_env)?
                .trim()
                .to_string();
            ensure!(
                (2..=128).contains(&pool_address.len())
                    && pool_address.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    }),
                "FEED_COINGECKO_POOL_ADDRESS must be a valid pool address"
            );

            let poll_interval_secs = env_value("FEED_COINGECKO_POLL_INTERVAL", "10", &local_env)?
                .parse::<u64>()
                .context("FEED_COINGECKO_POLL_INTERVAL must be a positive integer")?;
            ensure!(
                poll_interval_secs >= 5,
                "FEED_COINGECKO_POLL_INTERVAL must be at least 5 seconds"
            );

            Some(CoinGeckoConfig {
                api_key: api_key.to_string(),
                api_plan,
                network,
                pool_address,
                poll_interval_secs,
            })
        } else {
            None
        };

        let configured_interval = match env::var("FEED_INTERVAL") {
            Ok(value) => Some(value),
            Err(env::VarError::NotPresent) => local_env.get("FEED_INTERVAL").cloned(),
            Err(env::VarError::NotUnicode(_)) => bail!("FEED_INTERVAL must be valid UTF-8"),
        };
        if let Some(interval) = configured_interval
            && interval != "1m"
        {
            tracing::warn!(configured = %interval, "FEED_INTERVAL is ignored; all sources are consumed at 1m");
        }

        Ok(Self {
            source,
            symbol,
            db_path,
            start_time_ms,
            address: SocketAddr::new(host, port),
            rest_repair_interval_secs,
            rest_timeout_secs,
            ws_connect_timeout_secs,
            log_level,
            twelve_data_api_key,
            coingecko,
        })
    }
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
    fn default_listener_binds_all_interfaces() {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 8788);
        assert_eq!(address.to_string(), "0.0.0.0:8788");
    }

    #[test]
    fn parses_dotenv_assignments_and_comments() {
        let values = parse_env_contents(
            r#"
# local feed settings
FEED_SYMBOL=ethusdt # inline comment
export FEED_SOURCE='binance'
FEED_DB_PATH="data/feed # local.db"
"#,
        )
        .unwrap();
        assert_eq!(values["FEED_SYMBOL"], "ethusdt");
        assert_eq!(values["FEED_SOURCE"], "binance");
        assert_eq!(values["FEED_DB_PATH"], "data/feed # local.db");
    }
}

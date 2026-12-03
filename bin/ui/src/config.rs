use std::{
    collections::HashMap,
    env, fs,
    io::{self, ErrorKind},
    path::Path,
};

const PROJECT_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env");
const LOCAL_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env");
const LOCAL_DEV_ENV_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/.env.dev");

#[derive(Clone)]
pub struct UiConfig {
    pub feed_url: String,
    pub feed_websocket_url: Option<String>,
    pub market_url: Option<String>,
    pub market_websocket_url: Option<String>,
    pub symbols_url: String,
    pub symbol: String,
}

impl UiConfig {
    pub fn load() -> io::Result<Self> {
        let local_env = load_local_env()?;
        Ok(Self {
            feed_url: env_value("UI_FEED_URL", "http://127.0.0.1:8788", &local_env),
            feed_websocket_url: env_value_opt("UI_FEED_WEBSOCKET_URL", &local_env),
            market_url: env_value_opt("UI_MARKET_URL", &local_env),
            market_websocket_url: env_value_opt("UI_MARKET_WEBSOCKET_URL", &local_env),
            symbols_url: env_value(
                "UI_SYMBOLS_URL",
                "http://127.0.0.1:8790/symbols",
                &local_env,
            ),
            symbol: env_value("UI_SYMBOL", "BTCUSDT", &local_env),
        })
    }
}

fn env_value(name: &str, default: &str, local_env: &HashMap<String, String>) -> String {
    env_value_opt(name, local_env).unwrap_or_else(|| default.to_string())
}

fn env_value_opt(name: &str, local_env: &HashMap<String, String>) -> Option<String> {
    env::var(name).ok().or_else(|| local_env.get(name).cloned())
}

fn load_local_env() -> io::Result<HashMap<String, String>> {
    let mut values = HashMap::new();
    for path in [
        Path::new(PROJECT_ENV_FILE),
        Path::new(LOCAL_ENV_FILE),
        Path::new(LOCAL_DEV_ENV_FILE),
    ] {
        let contents = match fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("could not read {}: {error}", path.display()),
                ));
            }
        };
        let parsed = parse_env_contents(&contents).map_err(|error| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("invalid {}: {error}", path.display()),
            )
        })?;
        values.extend(parsed);
    }
    Ok(values)
}

fn parse_env_contents(contents: &str) -> io::Result<HashMap<String, String>> {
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
            return Err(invalid_env_line(index));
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
            return Err(invalid_env_line(index));
        }

        let raw_value = raw_value.trim();
        let value = match raw_value.as_bytes().first() {
            Some(b'"' | b'\'') => {
                let quote = raw_value.as_bytes()[0] as char;
                if raw_value.len() < 2 || !raw_value.ends_with(quote) {
                    return Err(invalid_env_line(index));
                }
                raw_value[1..raw_value.len() - 1].to_string()
            }
            _ => raw_value
                .split_once(" #")
                .map_or(raw_value, |(value, _)| value)
                .trim()
                .to_string(),
        };
        values.insert(name.to_string(), value);
    }
    Ok(values)
}

fn invalid_env_line(index: usize) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("line {} must use KEY=value syntax", index + 1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_assignments_and_comments() {
        let values = parse_env_contents(
            r#"
# local UI settings
UI_SYMBOL=ethusdt # inline comment
export UI_FEED_URL='http://localhost:8788'
UI_FEED_WEBSOCKET_URL="ws://localhost:8788/live/feed/ws"
UI_MARKET_URL=http://localhost:8789
UI_SYMBOLS_URL=http://localhost:8790/symbols
"#,
        )
        .unwrap();
        assert_eq!(values["UI_SYMBOL"], "ethusdt");
        assert_eq!(values["UI_FEED_URL"], "http://localhost:8788");
        assert_eq!(
            values["UI_FEED_WEBSOCKET_URL"],
            "ws://localhost:8788/live/feed/ws"
        );
        assert_eq!(values["UI_MARKET_URL"], "http://localhost:8789");
        assert_eq!(values["UI_SYMBOLS_URL"], "http://localhost:8790/symbols");
    }

    #[test]
    fn rejects_invalid_env_lines() {
        assert!(parse_env_contents("not an assignment").is_err());
        assert!(parse_env_contents("1INVALID=value").is_err());
        assert!(parse_env_contents("UI_SYMBOL='unterminated").is_err());
    }
}

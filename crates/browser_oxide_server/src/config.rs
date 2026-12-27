//! Server configuration loaded from environment variables and/or CLI arguments.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

/// Default bind address (`127.0.0.1:8787`).
pub const DEFAULT_BIND_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);

/// Default maximum number of concurrent browser instances.
pub const DEFAULT_MAX_INSTANCES: usize = 16;

/// Default directory for persistent `FsProfileStore` profile data.
pub const DEFAULT_DATA_DIR: &str = ".browser_oxide_data";

/// Default per-navigation timeout in milliseconds (30 seconds).
pub const DEFAULT_NAV_TIMEOUT_MS: u64 = 30_000;

/// Maximum accepted per-navigation timeout in milliseconds (24 hours), preventing
/// `Instant + Duration` overflow on untrusted input.
pub const MAX_NAV_TIMEOUT_MS: u64 = 86_400_000;

/// Configuration for the HTTP REST + WebSocket control plane server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Socket address to bind the HTTP/WebSocket server on.
    pub bind_addr: SocketAddr,
    /// Directory where persistent profiles (`FsProfileStore`) are stored.
    pub data_dir: PathBuf,
    /// Maximum number of concurrently running isolated browser instances.
    pub max_instances: usize,
    /// Optional GeoIP probe endpoints overriding engine defaults.
    /// When empty, engine default GeoIP endpoints are used.
    pub geo_probe_endpoints: Vec<String>,
    /// Optional Bearer authentication token for `/api/v1/*` and `/ws*` endpoints.
    pub api_token: Option<String>,
    /// Default navigation timeout in milliseconds when a navigate request omits `timeout_ms`.
    pub default_nav_timeout_ms: Option<u64>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: DEFAULT_BIND_ADDR,
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            max_instances: DEFAULT_MAX_INSTANCES,
            geo_probe_endpoints: Vec::new(),
            api_token: None,
            default_nav_timeout_ms: Some(DEFAULT_NAV_TIMEOUT_MS),
        }
    }
}

/// Errors encountered while parsing server configuration from env or CLI args.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid bind address '{value}': {source}")]
    InvalidBindAddr {
        value: String,
        #[source]
        source: std::net::AddrParseError,
    },
    #[error("invalid max_instances '{value}': must be a positive integer")]
    InvalidMaxInstances { value: String },
    #[error("invalid nav_timeout_ms '{value}': must be an integer in 1..={MAX_NAV_TIMEOUT_MS}")]
    InvalidNavTimeoutMs { value: String },
    #[error("missing value for CLI flag '{flag}'")]
    MissingFlagValue { flag: String },
    #[error("unknown CLI argument '{arg}' (use --help for usage)")]
    UnknownArg { arg: String },
}

/// Action returned by [`ServerConfig::from_env_and_args`] when `--help` or `--version` is requested.
#[derive(Debug, Clone)]
pub enum CliAction {
    Run(ServerConfig),
    PrintHelp,
    PrintVersion,
}

impl ServerConfig {
    /// Reads configuration from process environment variables:
    /// - `BROWSER_OXIDE_BIND` (default `127.0.0.1:8787`)
    /// - `BROWSER_OXIDE_DATA_DIR` (default `./.browser_oxide_data`)
    /// - `BROWSER_OXIDE_MAX_INSTANCES` (default `16`)
    /// - `BROWSER_OXIDE_API_TOKEN` (optional)
    /// - `BROWSER_OXIDE_GEO_PROBE_URL` (optional; comma-separated URLs supported)
    /// - `BROWSER_OXIDE_NAV_TIMEOUT_MS` (default `30000`)
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_lookup(|key| std::env::var(key).ok())
    }

    /// Reads configuration using a custom environment lookup function (useful for tests).
    pub fn from_env_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut cfg = Self::default();

        if let Some(bind) = lookup("BROWSER_OXIDE_BIND") {
            let trimmed = bind.trim();
            if !trimmed.is_empty() {
                cfg.bind_addr = trimmed
                    .parse()
                    .map_err(|source| ConfigError::InvalidBindAddr {
                        value: trimmed.to_string(),
                        source,
                    })?;
            }
        }

        if let Some(dir) = lookup("BROWSER_OXIDE_DATA_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                cfg.data_dir = PathBuf::from(trimmed);
            }
        }

        if let Some(max_raw) = lookup("BROWSER_OXIDE_MAX_INSTANCES") {
            let trimmed = max_raw.trim();
            if !trimmed.is_empty() {
                cfg.max_instances = parse_positive_usize(trimmed)?;
            }
        }

        if let Some(token) = lookup("BROWSER_OXIDE_API_TOKEN") {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                cfg.api_token = Some(trimmed.to_string());
            }
        }

        if let Some(geo_raw) = lookup("BROWSER_OXIDE_GEO_PROBE_URL") {
            let endpoints = parse_comma_list(&geo_raw);
            if !endpoints.is_empty() {
                cfg.geo_probe_endpoints = endpoints;
            }
        }

        if let Some(nav_raw) = lookup("BROWSER_OXIDE_NAV_TIMEOUT_MS") {
            let trimmed = nav_raw.trim();
            if !trimmed.is_empty() {
                cfg.default_nav_timeout_ms = Some(parse_nav_timeout_ms(trimmed)?);
            }
        }

        Ok(cfg)
    }

    /// Reads configuration from environment variables and applies CLI flag overrides.
    pub fn from_env_and_args<I, S>(args: I) -> Result<CliAction, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let cfg = Self::from_env()?;
        Self::apply_args(cfg, args)
    }

    /// Applies CLI flags onto an existing [`ServerConfig`].
    pub fn apply_args<I, S>(mut cfg: Self, args: I) -> Result<CliAction, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter();
        while let Some(raw) = iter.next() {
            let arg = raw.as_ref();
            match arg {
                "-h" | "--help" => return Ok(CliAction::PrintHelp),
                "-V" | "--version" => return Ok(CliAction::PrintVersion),
                "--bind" => {
                    let val = next_value(&mut iter, "--bind")?;
                    cfg.bind_addr =
                        val.trim()
                            .parse()
                            .map_err(|source| ConfigError::InvalidBindAddr {
                                value: val.clone(),
                                source,
                            })?;
                }
                "--data-dir" => {
                    let val = next_value(&mut iter, "--data-dir")?;
                    cfg.data_dir = PathBuf::from(val.trim());
                }
                "--max-instances" => {
                    let val = next_value(&mut iter, "--max-instances")?;
                    cfg.max_instances = parse_positive_usize(val.trim())?;
                }
                "--api-token" => {
                    let val = next_value(&mut iter, "--api-token")?;
                    let trimmed = val.trim();
                    cfg.api_token = if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed.to_string())
                    };
                }
                "--geo-probe-url" => {
                    let val = next_value(&mut iter, "--geo-probe-url")?;
                    let parsed = parse_comma_list(&val);
                    if !parsed.is_empty() {
                        cfg.geo_probe_endpoints = parsed;
                    }
                }
                "--nav-timeout-ms" => {
                    let val = next_value(&mut iter, "--nav-timeout-ms")?;
                    cfg.default_nav_timeout_ms = Some(parse_nav_timeout_ms(val.trim())?);
                }
                other if other.starts_with("--bind=") => {
                    let val = &other["--bind=".len()..];
                    cfg.bind_addr =
                        val.trim()
                            .parse()
                            .map_err(|source| ConfigError::InvalidBindAddr {
                                value: val.to_string(),
                                source,
                            })?;
                }
                other if other.starts_with("--data-dir=") => {
                    cfg.data_dir = PathBuf::from(other["--data-dir=".len()..].trim());
                }
                other if other.starts_with("--max-instances=") => {
                    let val = other["--max-instances=".len()..].trim();
                    cfg.max_instances = parse_positive_usize(val)?;
                }
                other if other.starts_with("--api-token=") => {
                    let val = other["--api-token=".len()..].trim();
                    cfg.api_token = if val.is_empty() {
                        None
                    } else {
                        Some(val.to_string())
                    };
                }
                other if other.starts_with("--geo-probe-url=") => {
                    let parsed = parse_comma_list(&other["--geo-probe-url=".len()..]);
                    if !parsed.is_empty() {
                        cfg.geo_probe_endpoints = parsed;
                    }
                }
                other if other.starts_with("--nav-timeout-ms=") => {
                    let val = other["--nav-timeout-ms=".len()..].trim();
                    cfg.default_nav_timeout_ms = Some(parse_nav_timeout_ms(val)?);
                }
                other => {
                    return Err(ConfigError::UnknownArg {
                        arg: other.to_string(),
                    });
                }
            }
        }
        Ok(CliAction::Run(cfg))
    }

    /// Formats CLI usage text.
    pub fn usage() -> &'static str {
        "\
browser-oxide-server — BrowserOxide HTTP REST + WebSocket control plane

USAGE:
  browser-oxide-server [OPTIONS]

OPTIONS:
  --bind <ADDR>           Bind address (env: BROWSER_OXIDE_BIND, default: 127.0.0.1:8787)
  --data-dir <PATH>       Profile store directory (env: BROWSER_OXIDE_DATA_DIR, default: ./.browser_oxide_data)
  --max-instances <N>     Max concurrent browser instances (env: BROWSER_OXIDE_MAX_INSTANCES, default: 16)
  --api-token <TOKEN>     Optional Bearer auth token (env: BROWSER_OXIDE_API_TOKEN)
  --geo-probe-url <URLS>  Comma-separated GeoIP probe URL(s) (env: BROWSER_OXIDE_GEO_PROBE_URL)
  --nav-timeout-ms <MS>   Default navigation timeout in ms (env: BROWSER_OXIDE_NAV_TIMEOUT_MS, default: 30000)
  -h, --help              Print help and exit
  -V, --version           Print version and exit
"
    }
}

fn next_value<I, S>(iter: &mut I, flag: &str) -> Result<String, ConfigError>
where
    I: Iterator<Item = S>,
    S: AsRef<str>,
{
    iter.next()
        .map(|s| s.as_ref().to_string())
        .ok_or_else(|| ConfigError::MissingFlagValue {
            flag: flag.to_string(),
        })
}

fn parse_positive_usize(raw: &str) -> Result<usize, ConfigError> {
    match raw.parse::<usize>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(ConfigError::InvalidMaxInstances {
            value: raw.to_string(),
        }),
    }
}

fn parse_nav_timeout_ms(raw: &str) -> Result<u64, ConfigError> {
    match raw.parse::<u64>() {
        Ok(ms) if (1..=MAX_NAV_TIMEOUT_MS).contains(&ms) => Ok(ms),
        _ => Err(ConfigError::InvalidNavTimeoutMs {
            value: raw.to_string(),
        }),
    }
}

fn parse_comma_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn parses_env_and_cli_overrides() {
        let mut env = HashMap::new();
        env.insert("BROWSER_OXIDE_BIND", "127.0.0.1:9999");
        env.insert("BROWSER_OXIDE_DATA_DIR", "/tmp/bo-data");
        env.insert("BROWSER_OXIDE_MAX_INSTANCES", "32");
        env.insert("BROWSER_OXIDE_API_TOKEN", "env-token");
        env.insert(
            "BROWSER_OXIDE_GEO_PROBE_URL",
            "http://127.0.0.1:8001/geo, http://127.0.0.1:8002/geo",
        );
        env.insert("BROWSER_OXIDE_NAV_TIMEOUT_MS", "45000");

        let cfg = ServerConfig::from_env_lookup(|k| env.get(k).map(|v| (*v).to_string())).unwrap();
        assert_eq!(cfg.bind_addr.to_string(), "127.0.0.1:9999");
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/bo-data"));
        assert_eq!(cfg.max_instances, 32);
        assert_eq!(cfg.api_token.as_deref(), Some("env-token"));
        assert_eq!(
            cfg.geo_probe_endpoints,
            vec!["http://127.0.0.1:8001/geo", "http://127.0.0.1:8002/geo"]
        );
        assert_eq!(cfg.default_nav_timeout_ms, Some(45_000));

        let action = ServerConfig::apply_args(
            cfg,
            [
                "--bind=127.0.0.1:8080",
                "--max-instances",
                "4",
                "--api-token",
                "cli-tok",
                "--nav-timeout-ms=12000",
            ],
        )
        .unwrap();
        let CliAction::Run(overridden) = action else {
            panic!("expected CliAction::Run");
        };
        assert_eq!(overridden.bind_addr.to_string(), "127.0.0.1:8080");
        assert_eq!(overridden.max_instances, 4);
        assert_eq!(overridden.api_token.as_deref(), Some("cli-tok"));
        assert_eq!(overridden.default_nav_timeout_ms, Some(12_000));
    }

    #[test]
    fn rejects_zero_max_instances_and_bad_bind() {
        assert!(
            ServerConfig::apply_args(ServerConfig::default(), ["--max-instances", "0"]).is_err()
        );
        assert!(
            ServerConfig::apply_args(ServerConfig::default(), ["--nav-timeout-ms", "0"]).is_err()
        );
        assert!(ServerConfig::apply_args(
            ServerConfig::default(),
            ["--nav-timeout-ms", "999999999999"]
        )
        .is_err());
        assert!(
            ServerConfig::apply_args(ServerConfig::default(), ["--bind", "not-an-addr"]).is_err()
        );
        assert!(ServerConfig::apply_args(ServerConfig::default(), ["--unknown"]).is_err());
    }
}

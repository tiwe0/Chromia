//! Server configuration loaded from environment variables and/or CLI arguments.

use chromia::net::proxy::system::{
    SystemProxySettings, detect_system_proxy_settings, from_env_lookup_with_bypass,
    is_system_proxy_disabled, normalize_proxy_candidate,
};
use chromia::net::proxy::{ProxyConfig, redact_raw_proxy_url};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

/// Default bind address (`127.0.0.1:8787`).
pub const DEFAULT_BIND_ADDR: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8787);

/// Default maximum number of concurrent browser instances.
pub const DEFAULT_MAX_INSTANCES: usize = 16;

/// Default directory for persistent `FsProfileStore` profile data.
pub const DEFAULT_DATA_DIR: &str = ".chromia_data";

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
    /// Optional Bearer authentication token for `/api/v1/*`, `/ws*`, `/json*`,
    /// `/devtools/*`, and `/cdp/*` endpoints.
    pub api_token: Option<String>,
    /// Default navigation timeout in milliseconds when a navigate request omits `timeout_ms`.
    pub default_nav_timeout_ms: Option<u64>,
    /// Optional server-wide default proxy applied to instances created without an explicit
    /// per-instance or profile proxy (unless the caller sets `direct: true`).
    ///
    /// Always `None` in [`ServerConfig::default()`] so tests and embedded callers remain
    /// strictly isolated by default.
    pub default_proxy: Option<ProxyConfig>,
    /// Host/CIDR bypass rules associated with [`Self::default_proxy`] when it was
    /// auto-detected from ambient `HTTP(S)_PROXY`+`NO_PROXY` or OS system proxy
    /// settings (`ExceptionsList` / `ProxyOverride`). Always empty for explicit
    /// `--default-proxy` / `CHROMIA_DEFAULT_PROXY` / `CHROMIA_PROXY`.
    pub default_proxy_bypass: Vec<String>,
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
            default_proxy: None,
            default_proxy_bypass: Vec::new(),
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
    #[error("invalid default proxy '{value}': {reason}")]
    InvalidDefaultProxy { value: String, reason: String },
    #[error("missing value for CLI flag '{flag}'")]
    MissingFlagValue { flag: String },
    #[error("unknown CLI argument '{arg}' (use --help for usage)")]
    UnknownArg { arg: String },
}

/// Action returned by [`ServerConfig::from_env_and_args`] when `--help` or `--version` is requested.
#[derive(Debug, Clone)]
pub enum CliAction {
    Run(Box<ServerConfig>),
    PrintHelp,
    PrintVersion,
}

impl ServerConfig {
    /// Reads configuration from process environment variables:
    /// - `CHROMIA_BIND` (default `127.0.0.1:8787`)
    /// - `CHROMIA_DATA_DIR` (default `./.chromia_data`)
    /// - `CHROMIA_MAX_INSTANCES` (default `16`)
    /// - `CHROMIA_API_TOKEN` (optional)
    /// - `CHROMIA_GEO_PROBE_URL` (optional; comma-separated URLs supported)
    /// - `CHROMIA_NAV_TIMEOUT_MS` (default `30000`)
    /// - `CHROMIA_DEFAULT_PROXY` / `CHROMIA_PROXY` (optional explicit default proxy)
    /// - `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` + OS system proxy (auto-detected
    ///   unless `CHROMIA_NO_SYSTEM_PROXY=1`)
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_env_lookup_with_system(
            |key| std::env::var(key).ok(),
            true,
            detect_system_proxy_settings,
        )
    }

    /// Reads configuration using a custom environment lookup function without
    /// querying OS system proxy settings (deterministic for unit tests).
    pub fn from_env_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::from_env_lookup_with_system(lookup, true, || None)
    }

    /// Reads configuration using injected env lookup and OS system-proxy detector.
    pub fn from_env_lookup_with_system<F, S>(
        lookup: F,
        allow_system_proxy: bool,
        detect_system: S,
    ) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
        S: FnOnce() -> Option<SystemProxySettings>,
    {
        let mut cfg = Self::default();

        if let Some(bind) = lookup("CHROMIA_BIND") {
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

        if let Some(dir) = lookup("CHROMIA_DATA_DIR") {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                cfg.data_dir = PathBuf::from(trimmed);
            }
        }

        if let Some(max_raw) = lookup("CHROMIA_MAX_INSTANCES") {
            let trimmed = max_raw.trim();
            if !trimmed.is_empty() {
                cfg.max_instances = parse_positive_usize(trimmed)?;
            }
        }

        if let Some(token) = lookup("CHROMIA_API_TOKEN") {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                cfg.api_token = Some(trimmed.to_string());
            }
        }

        if let Some(geo_raw) = lookup("CHROMIA_GEO_PROBE_URL") {
            let endpoints = parse_comma_list(&geo_raw);
            if !endpoints.is_empty() {
                cfg.geo_probe_endpoints = endpoints;
            }
        }

        if let Some(nav_raw) = lookup("CHROMIA_NAV_TIMEOUT_MS") {
            let trimmed = nav_raw.trim();
            if !trimmed.is_empty() {
                cfg.default_nav_timeout_ms = Some(parse_nav_timeout_ms(trimmed)?);
            }
        }

        if let Some(raw) = lookup("CHROMIA_DEFAULT_PROXY")
            .filter(|v| !v.trim().is_empty())
            .or_else(|| lookup("CHROMIA_PROXY").filter(|v| !v.trim().is_empty()))
        {
            cfg.default_proxy = Some(parse_default_proxy(&raw)?);
            cfg.default_proxy_bypass.clear();
        } else if allow_system_proxy && !is_system_proxy_disabled(&lookup) {
            match from_env_lookup_with_bypass(&lookup) {
                Ok(Some(resolved)) => {
                    cfg.default_proxy = Some(resolved.config);
                    cfg.default_proxy_bypass = resolved.bypass;
                }
                Ok(None) => {
                    if let Some(sys) = detect_system() {
                        cfg.default_proxy = Some(sys.proxy);
                        cfg.default_proxy_bypass = sys.exceptions;
                    }
                }
                Err(err) => {
                    tracing::warn!("ignoring malformed ambient HTTP(S)_PROXY/ALL_PROXY: {err}");
                    if let Some(sys) = detect_system() {
                        cfg.default_proxy = Some(sys.proxy);
                        cfg.default_proxy_bypass = sys.exceptions;
                    }
                }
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
        Self::from_env_and_args_with(
            |key| std::env::var(key).ok(),
            detect_system_proxy_settings,
            args,
        )
    }

    /// Reads configuration from injected env lookup, OS system-proxy detector,
    /// and CLI arguments (enables deterministic testing of `--no-system-proxy`
    /// and `--default-proxy` precedence).
    pub fn from_env_and_args_with<F, D, I, S>(
        lookup: F,
        detect_system: D,
        args: I,
    ) -> Result<CliAction, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
        D: FnOnce() -> Option<SystemProxySettings>,
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let raw_args: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
        for arg in &raw_args {
            match arg.as_str() {
                "-h" | "--help" => return Ok(CliAction::PrintHelp),
                "-V" | "--version" => return Ok(CliAction::PrintVersion),
                _ => {}
            }
        }
        let cli_no_system = raw_args.iter().any(|a| a == "--no-system-proxy");
        let cfg = Self::from_env_lookup_with_system(&lookup, !cli_no_system, detect_system)?;
        Self::apply_args_inner(cfg, &raw_args, false)
    }

    /// Applies CLI flags onto an existing [`ServerConfig`].
    pub fn apply_args<I, S>(cfg: Self, args: I) -> Result<CliAction, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self::apply_args_inner(cfg, args, true)
    }

    fn apply_args_inner<I, S>(
        mut cfg: Self,
        args: I,
        clear_on_no_system: bool,
    ) -> Result<CliAction, ConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter();
        let mut cli_explicit_proxy = false;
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
                "--default-proxy" => {
                    let val = next_value(&mut iter, "--default-proxy")?;
                    let trimmed = val.trim();
                    cfg.default_proxy = if trimmed.is_empty() {
                        None
                    } else {
                        Some(parse_default_proxy(trimmed)?)
                    };
                    cfg.default_proxy_bypass.clear();
                    cli_explicit_proxy = true;
                }
                "--no-system-proxy" => {
                    if clear_on_no_system && !cli_explicit_proxy {
                        cfg.default_proxy = None;
                        cfg.default_proxy_bypass.clear();
                    }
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
                other if other.starts_with("--default-proxy=") => {
                    let val = other["--default-proxy=".len()..].trim();
                    cfg.default_proxy = if val.is_empty() {
                        None
                    } else {
                        Some(parse_default_proxy(val)?)
                    };
                    cfg.default_proxy_bypass.clear();
                    cli_explicit_proxy = true;
                }
                other => {
                    return Err(ConfigError::UnknownArg {
                        arg: other.to_string(),
                    });
                }
            }
        }
        Ok(CliAction::Run(Box::new(cfg)))
    }

    /// Formats CLI usage text.
    pub fn usage() -> &'static str {
        "\
chromia-manager — Chromia HTTP REST, WebSocket & CDP control plane

USAGE:
  chromia-manager [OPTIONS]

OPTIONS:
  --bind <ADDR>           Bind address (env: CHROMIA_BIND, default: 127.0.0.1:8787)
  --data-dir <PATH>       Profile store directory (env: CHROMIA_DATA_DIR, default: ./.chromia_data)
  --max-instances <N>     Max concurrent browser instances (env: CHROMIA_MAX_INSTANCES, default: 16)
  --api-token <TOKEN>     Optional Bearer auth token (env: CHROMIA_API_TOKEN)
  --geo-probe-url <URLS>  Comma-separated GeoIP probe URL(s) (env: CHROMIA_GEO_PROBE_URL)
  --nav-timeout-ms <MS>   Default navigation timeout in ms (env: CHROMIA_NAV_TIMEOUT_MS, default: 30000)
  --default-proxy <URL>   Default proxy for instances without one (env: CHROMIA_DEFAULT_PROXY)
  --no-system-proxy       Disable auto-detection of HTTP(S)_PROXY / OS system proxy (env: CHROMIA_NO_SYSTEM_PROXY=1)
  -h, --help              Print help and exit
  -V, --version           Print version and exit
"
    }
}

fn parse_default_proxy(raw: &str) -> Result<ProxyConfig, ConfigError> {
    normalize_proxy_candidate(raw, "http").map_err(|err| ConfigError::InvalidDefaultProxy {
        value: redact_raw_proxy_url(raw),
        reason: err.to_string(),
    })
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
        env.insert("CHROMIA_BIND", "127.0.0.1:9999");
        env.insert("CHROMIA_DATA_DIR", "/tmp/bo-data");
        env.insert("CHROMIA_MAX_INSTANCES", "32");
        env.insert("CHROMIA_API_TOKEN", "env-token");
        env.insert(
            "CHROMIA_GEO_PROBE_URL",
            "http://127.0.0.1:8001/geo, http://127.0.0.1:8002/geo",
        );
        env.insert("CHROMIA_NAV_TIMEOUT_MS", "45000");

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
        assert!(
            ServerConfig::apply_args(
                ServerConfig::default(),
                ["--nav-timeout-ms", "999999999999"]
            )
            .is_err()
        );
        assert!(
            ServerConfig::apply_args(ServerConfig::default(), ["--bind", "not-an-addr"]).is_err()
        );
        assert!(ServerConfig::apply_args(ServerConfig::default(), ["--unknown"]).is_err());
    }

    #[test]
    fn default_proxy_precedence_and_no_system_proxy_flags() {
        assert!(ServerConfig::default().default_proxy.is_none());
        assert!(ServerConfig::default().default_proxy_bypass.is_empty());

        let sys_proxy = || {
            Some(SystemProxySettings {
                proxy: ProxyConfig::parse("http://sys.local:7890").unwrap(),
                exceptions: vec!["127.0.0.1".into(), "*.local".into()],
            })
        };

        // 1. OS system proxy & ExceptionsList picked up when env & CLI are empty
        let CliAction::Run(cfg) =
            ServerConfig::from_env_and_args_with(|_| None, sys_proxy, [""; 0]).unwrap()
        else {
            panic!("expected Run");
        };
        assert_eq!(
            cfg.default_proxy.as_ref().map(ProxyConfig::redacted_url),
            Some("http://sys.local:7890".to_string())
        );
        assert_eq!(cfg.default_proxy_bypass, vec!["127.0.0.1", "*.local"]);

        // 2. HTTPS_PROXY + NO_PROXY beats OS system proxy and preserves NO_PROXY
        let CliAction::Run(cfg) = ServerConfig::from_env_and_args_with(
            |k| match k {
                "HTTPS_PROXY" => Some("http://env.local:8443".into()),
                "NO_PROXY" => Some("localhost,127.0.0.1".into()),
                _ => None,
            },
            sys_proxy,
            [""; 0],
        )
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(cfg.default_proxy.as_ref().unwrap().host(), "env.local");
        assert_eq!(cfg.default_proxy_bypass, vec!["localhost", "127.0.0.1"]);

        // 3. CHROMIA_DEFAULT_PROXY beats CHROMIA_PROXY and HTTPS_PROXY (empty bypass)
        let CliAction::Run(cfg) = ServerConfig::from_env_and_args_with(
            |k| match k {
                "CHROMIA_DEFAULT_PROXY" => Some("socks5://def.local:1080".into()),
                "CHROMIA_PROXY" => Some("http://chromia.local:8080".into()),
                "HTTPS_PROXY" => Some("http://env.local:8443".into()),
                "NO_PROXY" => Some("127.0.0.1".into()),
                _ => None,
            },
            sys_proxy,
            [""; 0],
        )
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(cfg.default_proxy.as_ref().unwrap().host(), "def.local");
        assert!(cfg.default_proxy_bypass.is_empty());

        // 4. --no-system-proxy disables HTTPS_PROXY & OS system proxy
        let CliAction::Run(cfg) = ServerConfig::from_env_and_args_with(
            |k| (k == "HTTPS_PROXY").then(|| "http://env.local:8443".into()),
            sys_proxy,
            ["--no-system-proxy"],
        )
        .unwrap() else {
            panic!("expected Run");
        };
        assert!(cfg.default_proxy.is_none());
        assert!(cfg.default_proxy_bypass.is_empty());

        // 5. CHROMIA_NO_SYSTEM_PROXY=1 disables HTTPS_PROXY & OS system proxy
        let CliAction::Run(cfg) = ServerConfig::from_env_and_args_with(
            |k| match k {
                "CHROMIA_NO_SYSTEM_PROXY" => Some("1".into()),
                "HTTPS_PROXY" => Some("http://env.local:8443".into()),
                _ => None,
            },
            sys_proxy,
            [""; 0],
        )
        .unwrap() else {
            panic!("expected Run");
        };
        assert!(cfg.default_proxy.is_none());

        // 6. CLI --default-proxy wins over --no-system-proxy and env (empty bypass)
        let CliAction::Run(cfg) = ServerConfig::from_env_and_args_with(
            |k| match k {
                "HTTPS_PROXY" => Some("http://env.local:8443".into()),
                "NO_PROXY" => Some("127.0.0.1".into()),
                _ => None,
            },
            sys_proxy,
            [
                "--no-system-proxy",
                "--default-proxy=socks5://u:p@cli.local:1080",
            ],
        )
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(
            cfg.default_proxy.as_ref().map(ProxyConfig::redacted_url),
            Some("socks5://***@cli.local:1080".to_string())
        );
        assert!(cfg.default_proxy_bypass.is_empty());

        // 7. Invalid default proxy redacts embedded credentials in error message
        let err = ServerConfig::apply_args(
            ServerConfig::default(),
            ["--default-proxy", "ftp://alice:SuperSecret@bad.local:21"],
        )
        .unwrap_err()
        .to_string();
        assert!(!err.contains("SuperSecret"), "error leaked password: {err}");
        assert!(!err.contains("alice"), "error leaked username: {err}");
    }
}

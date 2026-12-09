use std::env;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordType {
    A,
    Aaaa,
}

impl RecordType {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_uppercase().as_str() {
            "A" => Ok(Self::A),
            "AAAA" => Ok(Self::Aaaa),
            other => Err(format!(
                "Unsupported CF_RECORD_TYPE '{other}'; expected A or AAAA"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Aaaa => "AAAA",
        }
    }

    pub fn matches_ip(self, ip: IpAddr) -> bool {
        match self {
            Self::A => ip.is_ipv4(),
            Self::Aaaa => ip.is_ipv6(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub cfst_bin_path: PathBuf,
    pub cfst_work_dir: PathBuf,
    pub cfst_args: Vec<String>,
    pub cfst_result_csv: PathBuf,
    pub cfst_manage_output_arg: bool,
    pub cf_api_token: String,
    pub cf_zone_id: Option<String>,
    pub cf_zone_name: Option<String>,
    pub cf_record_names: Vec<String>,
    pub cf_record_type: RecordType,
    pub cf_record_count: usize,
    pub cf_ttl: u32,
    pub cf_proxied: bool,
    pub min_download_mbps: f64,
    pub run_interval_secs: Option<u64>,
    pub dry_run: bool,
}

impl Config {
    pub fn load(
        env_path: &Path,
        dry_run_override: bool,
        interval_override: Option<u64>,
    ) -> Result<Self, String> {
        dotenvy::from_path_override(env_path)
            .map_err(|e| format!("Failed to load env file {}: {e}", env_path.display()))?;

        let env_dir = env_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        let cfst_bin_raw = required_var("CFST_BIN_PATH")?;
        let cfst_bin_path = resolve_path(env_dir, &cfst_bin_raw);

        let cfst_work_dir = match optional_var("CFST_WORK_DIR") {
            Some(dir) => resolve_path(env_dir, &dir),
            None => cfst_bin_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| env_dir.to_path_buf()),
        };

        let cfst_args_raw = optional_var("CFST_ARGS").unwrap_or_default();
        let cfst_args = split_args(&cfst_args_raw)?;

        let cfst_result_csv = match optional_var("CFST_RESULT_CSV") {
            Some(p) => resolve_path(&cfst_work_dir, &p),
            None => cfst_work_dir.join("result.csv"),
        };

        let cfst_manage_output_arg = parse_bool_env("CFST_MANAGE_OUTPUT_ARG", true)?;
        let cf_api_token = required_var("CF_API_TOKEN")?;
        let cf_zone_id = optional_var("CF_ZONE_ID");
        let cf_zone_name = optional_var("CF_ZONE_NAME");
        if cf_zone_id.is_none() && cf_zone_name.is_none() {
            return Err("Either CF_ZONE_ID or CF_ZONE_NAME must be set in .env".to_string());
        }

        let cf_record_names: Vec<String> = required_var("CF_RECORD_NAME")?
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        if cf_record_names.is_empty() {
            return Err("CF_RECORD_NAME must contain at least one hostname".to_string());
        }

        let cf_record_type = match optional_var("CF_RECORD_TYPE") {
            Some(v) => RecordType::parse(&v)?,
            None => RecordType::A,
        };

        let cf_record_count = match optional_var("CF_RECORD_COUNT") {
            Some(v) => v
                .parse::<usize>()
                .map_err(|e| format!("Invalid CF_RECORD_COUNT '{v}': {e}"))?,
            None => 1,
        };
        if cf_record_count == 0 {
            return Err("CF_RECORD_COUNT must be >= 1".to_string());
        }

        let cf_ttl = match optional_var("CF_TTL") {
            Some(v) => v
                .parse::<u32>()
                .map_err(|e| format!("Invalid CF_TTL '{v}': {e}"))?,
            None => 60,
        };
        if cf_ttl != 1 && cf_ttl < 60 {
            return Err("CF_TTL must be 1 (auto) or >= 60".to_string());
        }

        let cf_proxied = parse_bool_env("CF_PROXIED", false)?;
        let min_download_mbps = match optional_var("MIN_DOWNLOAD_MBPS") {
            Some(v) => v
                .parse::<f64>()
                .map_err(|e| format!("Invalid MIN_DOWNLOAD_MBPS '{v}': {e}"))?,
            None => 0.0,
        };
        if min_download_mbps < 0.0 {
            return Err("MIN_DOWNLOAD_MBPS must be >= 0".to_string());
        }

        let env_interval = match optional_var("RUN_INTERVAL_SECONDS") {
            Some(v) => {
                let secs = v
                    .parse::<u64>()
                    .map_err(|e| format!("Invalid RUN_INTERVAL_SECONDS '{v}': {e}"))?;
                (secs > 0).then_some(secs)
            }
            None => None,
        };
        let run_interval_secs = interval_override.or(env_interval);

        let dry_run = dry_run_override || parse_bool_env("DRY_RUN", false)?;

        Ok(Self {
            cfst_bin_path,
            cfst_work_dir,
            cfst_args,
            cfst_result_csv,
            cfst_manage_output_arg,
            cf_api_token,
            cf_zone_id,
            cf_zone_name,
            cf_record_names,
            cf_record_type,
            cf_record_count,
            cf_ttl,
            cf_proxied,
            min_download_mbps,
            run_interval_secs,
            dry_run,
        })
    }
}

fn required_var(key: &str) -> Result<String, String> {
    optional_var(key).ok_or_else(|| format!("Missing required env var: {key}"))
}

fn optional_var(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn parse_bool_env(key: &str, default: bool) -> Result<bool, String> {
    match optional_var(key) {
        None => Ok(default),
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            _ => Err(format!("Invalid boolean for {key}: '{v}'")),
        },
    }
}

fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let expanded = expand_tilde(raw);
    if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

/// Splits a CLI argument string into tokens, respecting single/double quotes and backslash escapes.
pub fn split_args(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    } else {
                        return Err("Trailing backslash in CFST_ARGS".to_string());
                    }
                } else {
                    current.push(c);
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_token = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        in_token = true;
                    } else {
                        return Err("Trailing backslash in CFST_ARGS".to_string());
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }

    if quote.is_some() {
        return Err("Unclosed quote in CFST_ARGS".to_string());
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_args_handles_quotes_and_spaces() {
        let parsed =
            split_args(r#"-n 200 -t 4 -url "https://cf.xiu2.xyz/url" -cfcolo 'HKG,NRT' -p 0"#)
                .unwrap();
        assert_eq!(
            parsed,
            vec![
                "-n",
                "200",
                "-t",
                "4",
                "-url",
                "https://cf.xiu2.xyz/url",
                "-cfcolo",
                "HKG,NRT",
                "-p",
                "0"
            ]
        );
    }

    #[test]
    fn split_args_rejects_unclosed_quote() {
        assert!(split_args(r#"-url "https://example.com"#).is_err());
    }

    #[test]
    fn loads_env_example_without_parse_errors() {
        let env_example = Path::new(env!("CARGO_MANIFEST_DIR")).join(".env.example");
        let cfg = Config::load(&env_example, false, None).unwrap();
        assert_eq!(cfg.cf_record_type, RecordType::A);
        assert_eq!(cfg.cf_record_count, 1);
        assert_eq!(cfg.cf_record_names, vec!["cfip.example.com"]);
        assert!(!cfg.cf_proxied);
        assert!(!cfg.cfst_args.is_empty());
    }
}

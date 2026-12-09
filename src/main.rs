mod cfst;
mod cloudflare;
mod config;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use crate::cfst::{parse_result_csv, run_speedtest};
use crate::cloudflare::CloudflareClient;
use crate::config::Config;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct CliOptions {
    env_path: Option<PathBuf>,
    dry_run: bool,
    skip_speedtest: bool,
    parse_only: bool,
    interval_secs: Option<u64>,
    version: bool,
    help: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let opts = parse_cli()?;
    if opts.help {
        print_help();
        return Ok(());
    }
    if opts.version {
        println!("cfst-ddns {VERSION}");
        return Ok(());
    }

    let env_path = resolve_env_path(opts.env_path.as_deref())?;
    let initial_cfg = Config::load(&env_path, opts.dry_run, opts.interval_secs)?;

    match initial_cfg.run_interval_secs {
        None => run_once(&initial_cfg, &opts),
        Some(interval) => {
            println!("Daemon mode enabled: running every {interval}s.");
            loop {
                // Reload .env each cycle so config tweaks take effect without restarting the service.
                match Config::load(&env_path, opts.dry_run, opts.interval_secs) {
                    Ok(cfg) => {
                        if let Err(err) = run_once(&cfg, &opts) {
                            eprintln!("Cycle failed: {err}");
                        }
                    }
                    Err(err) => eprintln!("Failed to reload {}: {err}", env_path.display()),
                }
                println!("Sleeping {interval}s before next cycle...");
                thread::sleep(Duration::from_secs(interval));
            }
        }
    }
}

fn run_once(cfg: &Config, opts: &CliOptions) -> Result<(), String> {
    if !opts.skip_speedtest {
        run_speedtest(cfg)?;
    } else {
        println!(
            "Skipping speedtest; reading existing CSV: {}",
            cfg.cfst_result_csv.display()
        );
    }

    let rows = parse_result_csv(&cfg.cfst_result_csv, cfg.cf_record_type, cfg.min_download_mbps)?;
    if rows.is_empty() {
        return Err(format!(
            "No qualifying {} IPs found (MIN_DOWNLOAD_MBPS={}); aborting DNS update",
            cfg.cf_record_type.as_str(),
            cfg.min_download_mbps
        ));
    }

    let selected: Vec<_> = rows.iter().take(cfg.cf_record_count).collect();
    println!("Selected top {} IP(s):", selected.len());
    for (i, row) in selected.iter().enumerate() {
        println!(
            "  #{}: {} | latency={:.2}ms | loss={:.2} | speed={:.2} MB/s | colo={}",
            i + 1,
            row.ip,
            row.latency_ms,
            row.loss_rate,
            row.download_mbps,
            row.colo
        );
    }

    let target_ips: Vec<_> = selected.iter().map(|r| r.ip).collect();
    if opts.parse_only {
        println!("--parse-only enabled: skipping Cloudflare API.");
        return Ok(());
    }

    let client = CloudflareClient::new(&cfg.cf_api_token)?;
    client.sync_dns_records(cfg, &target_ips)?;

    Ok(())
}

fn parse_cli() -> Result<CliOptions, String> {
    let mut opts = CliOptions {
        env_path: None,
        dry_run: false,
        skip_speedtest: false,
        parse_only: false,
        interval_secs: None,
        version: false,
        help: false,
    };

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--env" => {
                let path = args
                    .next()
                    .ok_or_else(|| "--env requires a file path".to_string())?;
                opts.env_path = Some(PathBuf::from(path));
            }
            "--dry-run" => opts.dry_run = true,
            "--skip-speedtest" => opts.skip_speedtest = true,
            "--parse-only" => opts.parse_only = true,
            "--interval" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--interval requires seconds".to_string())?;
                let secs = val
                    .parse::<u64>()
                    .map_err(|e| format!("Invalid --interval '{val}': {e}"))?;
                if secs == 0 {
                    return Err("--interval must be > 0".to_string());
                }
                opts.interval_secs = Some(secs);
            }
            "-V" | "--version" => opts.version = true,
            "-h" | "--help" => opts.help = true,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    Ok(opts)
}

fn resolve_env_path(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(format!("Specified env file does not exist: {}", p.display()));
    }

    let cwd_env = PathBuf::from(".env");
    if cwd_env.exists() {
        return Ok(cwd_env);
    }

    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(3) {
            let candidate = ancestor.join(".env");
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }

    Err("Could not find .env in current directory or binary directory; pass --env <path>".to_string())
}

fn print_help() {
    println!(
        "cfst-ddns {VERSION} - Run CloudflareSpeedTest and sync top IPs to Cloudflare DNS

USAGE:
    cfst-ddns [OPTIONS]

OPTIONS:
    --env <PATH>        Path to .env config file (default: auto-detect .env)
    --interval <SECS>   Run continuously every <SECS> seconds (overrides RUN_INTERVAL_SECONDS)
    --dry-run           Print planned DNS changes without calling Cloudflare write APIs
    --skip-speedtest    Reuse existing CFST_RESULT_CSV instead of running speedtest
    --parse-only        Run/parse speedtest without calling Cloudflare API at all
    -V, --version       Print version
    -h, --help          Show this help message"
    );
}

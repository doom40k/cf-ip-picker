use std::fs;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

use crate::config::{Config, RecordType};

#[derive(Debug, Clone, PartialEq)]
pub struct SpeedTestRow {
    pub ip: IpAddr,
    pub sent: u32,
    pub received: u32,
    pub loss_rate: f64,
    pub latency_ms: f64,
    pub download_mbps: f64,
    pub colo: String,
}

pub fn run_speedtest(cfg: &Config) -> Result<(), String> {
    if !cfg.cfst_bin_path.exists() {
        return Err(format!(
            "CFST binary/script not found: {}",
            cfg.cfst_bin_path.display()
        ));
    }

    ensure_executable(&cfg.cfst_bin_path)?;

    // Remove previous CSV so stale results cannot be consumed if speedtest produces nothing.
    match fs::remove_file(&cfg.cfst_result_csv) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "Failed to remove previous result file {}: {e}",
                cfg.cfst_result_csv.display()
            ));
        }
    }

    let mut cmd = Command::new(&cfg.cfst_bin_path);
    cmd.current_dir(&cfg.cfst_work_dir).args(&cfg.cfst_args);

    if cfg.cfst_manage_output_arg && !has_output_flag(&cfg.cfst_args) {
        cmd.arg("-o").arg(&cfg.cfst_result_csv);
    }

    println!(
        "Running speedtest: {} (cwd: {})",
        cfg.cfst_bin_path.display(),
        cfg.cfst_work_dir.display()
    );

    let status = cmd
        .status()
        .map_err(|e| format!("Failed to execute {}: {e}", cfg.cfst_bin_path.display()))?;

    if !status.success() {
        return Err(format!("Speedtest exited with status: {status}"));
    }

    Ok(())
}

#[cfg(unix)]
fn ensure_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let meta = fs::metadata(path)
        .map_err(|e| format!("Failed to inspect {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("CFST_BIN_PATH is not a file: {}", path.display()));
    }
    if meta.permissions().mode() & 0o111 == 0 {
        return Err(format!(
            "{} is not executable; run: chmod +x {}",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn parse_result_csv(
    path: &Path,
    record_type: RecordType,
    min_download_mbps: f64,
) -> Result<Vec<SpeedTestRow>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read speedtest result {}: {e}", path.display()))?;
    parse_result_csv_str(&raw, record_type, min_download_mbps)
}

pub fn parse_result_csv_str(
    raw: &str,
    record_type: RecordType,
    min_download_mbps: f64,
) -> Result<Vec<SpeedTestRow>, String> {
    let mut rows = Vec::new();
    let trimmed = raw.trim_start_matches('\u{feff}');

    for (idx, line) in trimmed.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let cols: Vec<&str> = line.split(',').map(clean_csv_cell).collect();
        if cols.len() < 6 {
            if idx == 0 {
                continue;
            }
            return Err(format!(
                "Unexpected CSV format on line {}: '{line}'",
                idx + 1
            ));
        }

        let Ok(ip) = cols[0].parse::<IpAddr>() else {
            if idx == 0 {
                // Header row (Chinese or English)
                continue;
            }
            return Err(format!("Invalid IP on line {}: '{}'", idx + 1, cols[0]));
        };

        if !record_type.matches_ip(ip) {
            continue;
        }

        let sent = cols[1]
            .parse::<u32>()
            .map_err(|e| format!("Invalid sent count on line {}: {e}", idx + 1))?;
        let received = cols[2]
            .parse::<u32>()
            .map_err(|e| format!("Invalid received count on line {}: {e}", idx + 1))?;
        let loss_rate = parse_metric(cols[3], &["%"])
            .map_err(|e| format!("Invalid loss rate on line {}: {e}", idx + 1))?;
        let latency_ms = parse_metric(cols[4], &["ms"])
            .map_err(|e| format!("Invalid latency on line {}: {e}", idx + 1))?;
        let download_mbps = parse_metric(cols[5], &["MB/s", "mb/s"])
            .map_err(|e| format!("Invalid download speed on line {}: {e}", idx + 1))?;
        let colo = cols.get(6).copied().unwrap_or("N/A").to_string();

        if download_mbps < min_download_mbps {
            continue;
        }

        rows.push(SpeedTestRow {
            ip,
            sent,
            received,
            loss_rate,
            latency_ms,
            download_mbps,
            colo,
        });
    }

    Ok(rows)
}

fn clean_csv_cell(s: &str) -> &str {
    s.trim().trim_matches('"').trim()
}

fn parse_metric(s: &str, suffixes: &[&str]) -> Result<f64, std::num::ParseFloatError> {
    let mut val = s.trim();
    for suffix in suffixes {
        if let Some(stripped) = val.strip_suffix(suffix) {
            val = stripped.trim();
            break;
        }
    }
    val.parse::<f64>()
}

fn has_output_flag(args: &[String]) -> bool {
    args.iter().any(|a| a == "-o" || a.starts_with("-o="))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CSV: &str = "\u{feff}IP 地址,已发送,已接收,丢包率,平均延迟,下载速度(MB/s),地区码
172.67.74.46,4,4,0.00,190.59,9.03,HKG
2606:4700:10::1,4,4,0.00,180.00,8.00,HKG
\"172.67.73.49\",4,4,0.00%,193.05 ms,5.61 MB/s,HKG
172.65.2.178,4,4,0.00,288.38,0.00,N/A
";

    #[test]
    fn parses_and_filters_ipv4_and_min_speed() {
        let rows = parse_result_csv_str(SAMPLE_CSV, RecordType::A, 1.0).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].ip.to_string(), "172.67.74.46");
        assert_eq!(rows[0].colo, "HKG");
        assert!((rows[0].download_mbps - 9.03).abs() < f64::EPSILON);
        assert_eq!(rows[1].ip.to_string(), "172.67.73.49");
        assert!((rows[1].download_mbps - 5.61).abs() < f64::EPSILON);
    }

    #[test]
    fn parses_and_filters_ipv6() {
        let rows = parse_result_csv_str(SAMPLE_CSV, RecordType::Aaaa, 0.0).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].ip.to_string(), "2606:4700:10::1");
    }
}

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use ureq::{Agent, AgentBuilder, Request};

use crate::config::{Config, RecordType};

const CF_API_BASE: &str = "https://api.cloudflare.com/client/v4";

#[derive(Debug, Deserialize)]
struct CfResponse<T> {
    success: bool,
    #[serde(default)]
    errors: Vec<CfApiError>,
    result: Option<T>,
}

#[derive(Debug, Deserialize)]
struct CfApiError {
    code: i64,
    message: String,
}

#[derive(Debug, Deserialize)]
struct Zone {
    id: String,
    name: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DnsRecord {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub record_type: String,
    pub content: String,
    pub ttl: u32,
    pub proxied: bool,
}

#[derive(Debug, Serialize)]
struct UpsertDnsRecordPayload<'a> {
    #[serde(rename = "type")]
    record_type: &'a str,
    name: &'a str,
    content: String,
    ttl: u32,
    proxied: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DnsPlan {
    pub unchanged: Vec<String>,
    pub updates: Vec<(String, String)>, // (record_id, new_ip)
    pub creates: Vec<String>,           // new_ip
    pub deletes: Vec<(String, String)>, // (record_id, old_ip)
}

pub struct CloudflareClient {
    agent: Agent,
    auth_header: String,
}

impl CloudflareClient {
    pub fn new(api_token: &str) -> Result<Self, String> {
        let agent = AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build();
        Ok(Self {
            agent,
            auth_header: format!("Bearer {api_token}"),
        })
    }

    pub fn sync_dns_records(&self, cfg: &Config, target_ips: &[IpAddr]) -> Result<(), String> {
        let zone_id = self.resolve_zone_id(cfg)?;

        for record_name in &cfg.cf_record_names {
            let existing =
                self.list_dns_records(&zone_id, record_name, cfg.cf_record_type)?;
            let plan = plan_dns_changes(&existing, target_ips, cfg.cf_ttl, cfg.cf_proxied);

            println!(
                "Cloudflare DNS plan for {record_name} ({}, ttl={}, proxied={}):",
                cfg.cf_record_type.as_str(),
                cfg.cf_ttl,
                cfg.cf_proxied
            );
            for ip in &plan.unchanged {
                println!("  [keep]   {ip}");
            }
            for (id, ip) in &plan.updates {
                println!("  [update] {id} -> {ip}");
            }
            for ip in &plan.creates {
                println!("  [create] {ip}");
            }
            for (id, ip) in &plan.deletes {
                println!("  [delete] {id} ({ip})");
            }

            if cfg.dry_run {
                println!("DRY_RUN enabled: skipping Cloudflare API writes for {record_name}.");
                continue;
            }

            for (record_id, ip) in &plan.updates {
                let payload = UpsertDnsRecordPayload {
                    record_type: cfg.cf_record_type.as_str(),
                    name: record_name,
                    content: ip.clone(),
                    ttl: cfg.cf_ttl,
                    proxied: cfg.cf_proxied,
                };
                let url = format!("{CF_API_BASE}/zones/{zone_id}/dns_records/{record_id}");
                let _: DnsRecord = self.send_json_body(self.authed(self.agent.put(&url)), &payload)?;
            }

            for ip in &plan.creates {
                let payload = UpsertDnsRecordPayload {
                    record_type: cfg.cf_record_type.as_str(),
                    name: record_name,
                    content: ip.clone(),
                    ttl: cfg.cf_ttl,
                    proxied: cfg.cf_proxied,
                };
                let url = format!("{CF_API_BASE}/zones/{zone_id}/dns_records");
                let _: DnsRecord = self.send_json_body(self.authed(self.agent.post(&url)), &payload)?;
            }

            for (record_id, _) in &plan.deletes {
                let url = format!("{CF_API_BASE}/zones/{zone_id}/dns_records/{record_id}");
                let _: serde_json::Value = self.send_empty(self.authed(self.agent.delete(&url)))?;
            }

            println!("Cloudflare DNS update completed for {record_name}.");
        }

        Ok(())
    }

    fn resolve_zone_id(&self, cfg: &Config) -> Result<String, String> {
        if let Some(id) = &cfg.cf_zone_id {
            return Ok(id.clone());
        }
        let zone_name = cfg
            .cf_zone_name
            .as_deref()
            .ok_or_else(|| "Missing CF_ZONE_NAME".to_string())?;

        let url = format!("{CF_API_BASE}/zones");
        let req = self.authed(self.agent.get(&url)).query("name", zone_name);
        let zones: Vec<Zone> = self.send_empty(req)?;
        zones
            .into_iter()
            .find(|z| z.name.eq_ignore_ascii_case(zone_name))
            .map(|z| z.id)
            .ok_or_else(|| format!("Cloudflare zone '{zone_name}' not found"))
    }

    fn list_dns_records(
        &self,
        zone_id: &str,
        record_name: &str,
        record_type: RecordType,
    ) -> Result<Vec<DnsRecord>, String> {
        let url = format!("{CF_API_BASE}/zones/{zone_id}/dns_records");
        let req = self
            .authed(self.agent.get(&url))
            .query("type", record_type.as_str())
            .query("name", record_name)
            .query("per_page", "100");
        self.send_empty(req)
    }

    fn authed(&self, req: Request) -> Request {
        req.set("Authorization", &self.auth_header)
            .set("Content-Type", "application/json")
    }

    fn send_empty<T: DeserializeOwned>(&self, req: Request) -> Result<T, String> {
        Self::parse_response(req.call())
    }

    fn send_json_body<T: DeserializeOwned, B: Serialize>(
        &self,
        req: Request,
        body: &B,
    ) -> Result<T, String> {
        Self::parse_response(req.send_json(body))
    }

    fn parse_response<T: DeserializeOwned>(
        res: Result<ureq::Response, ureq::Error>,
    ) -> Result<T, String> {
        let (status, body) = match res {
            Ok(resp) => {
                let status = resp.status();
                let text = resp
                    .into_string()
                    .map_err(|e| format!("Failed to read Cloudflare API response: {e}"))?;
                (status, text)
            }
            Err(ureq::Error::Status(status, resp)) => {
                let text = resp
                    .into_string()
                    .unwrap_or_else(|e| format!("<unreadable body: {e}>"));
                (status, text)
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(format!("Cloudflare API transport error: {err}"));
            }
        };

        let parsed: CfResponse<T> = serde_json::from_str(&body).map_err(|e| {
            format!("Invalid Cloudflare API JSON (HTTP {status}): {e}; body: {body}")
        })?;

        if !(200..300).contains(&status) || !parsed.success {
            let msg = parsed
                .errors
                .iter()
                .map(|e| format!("[{}] {}", e.code, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("Cloudflare API error (HTTP {status}): {msg}"));
        }

        parsed
            .result
            .ok_or_else(|| format!("Cloudflare API returned empty result (HTTP {status})"))
    }
}

pub fn plan_dns_changes(
    existing: &[DnsRecord],
    desired_ips: &[IpAddr],
    desired_ttl: u32,
    desired_proxied: bool,
) -> DnsPlan {
    let mut plan = DnsPlan::default();

    let mut desired_unique = Vec::new();
    let mut seen = HashSet::new();
    for ip in desired_ips {
        let s = ip.to_string();
        if seen.insert(s.clone()) {
            desired_unique.push(s);
        }
    }

    let desired_set: HashSet<&str> = desired_unique.iter().map(String::as_str).collect();
    let mut matched_ips = HashSet::new();
    let mut reusable = Vec::new();

    for rec in existing {
        if desired_set.contains(rec.content.as_str()) && matched_ips.insert(rec.content.clone()) {
            if rec.ttl == desired_ttl && rec.proxied == desired_proxied {
                plan.unchanged.push(rec.content.clone());
            } else {
                plan.updates.push((rec.id.clone(), rec.content.clone()));
            }
        } else {
            reusable.push(rec);
        }
    }

    let missing: Vec<String> = desired_unique
        .into_iter()
        .filter(|ip| !matched_ips.contains(ip))
        .collect();

    let mut reuse_iter = reusable.into_iter();
    for ip in missing {
        if let Some(rec) = reuse_iter.next() {
            plan.updates.push((rec.id.clone(), ip));
        } else {
            plan.creates.push(ip);
        }
    }

    for leftover in reuse_iter {
        plan.deletes
            .push((leftover.id.clone(), leftover.content.clone()));
    }

    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, ip: &str, ttl: u32, proxied: bool) -> DnsRecord {
        DnsRecord {
            id: id.to_string(),
            name: "cfip.example.com".to_string(),
            record_type: "A".to_string(),
            content: ip.to_string(),
            ttl,
            proxied,
        }
    }

    #[test]
    fn keeps_matching_record_without_writes() {
        let existing = vec![rec("1", "172.67.74.46", 60, false)];
        let desired = vec!["172.67.74.46".parse().unwrap()];
        let plan = plan_dns_changes(&existing, &desired, 60, false);
        assert_eq!(plan.unchanged, vec!["172.67.74.46"]);
        assert!(plan.updates.is_empty());
        assert!(plan.creates.is_empty());
        assert!(plan.deletes.is_empty());
    }

    #[test]
    fn updates_in_place_and_deletes_extras() {
        let existing = vec![
            rec("1", "1.1.1.1", 60, false),
            rec("2", "2.2.2.2", 60, false),
        ];
        let desired = vec!["172.67.74.46".parse().unwrap()];
        let plan = plan_dns_changes(&existing, &desired, 60, false);
        assert_eq!(
            plan.updates,
            vec![("1".to_string(), "172.67.74.46".to_string())]
        );
        assert!(plan.creates.is_empty());
        assert_eq!(
            plan.deletes,
            vec![("2".to_string(), "2.2.2.2".to_string())]
        );
    }

    #[test]
    fn creates_when_more_ips_desired_than_existing() {
        let existing = vec![rec("1", "172.67.74.46", 60, false)];
        let desired = vec![
            "172.67.74.46".parse().unwrap(),
            "104.26.1.10".parse().unwrap(),
        ];
        let plan = plan_dns_changes(&existing, &desired, 60, false);
        assert_eq!(plan.unchanged, vec!["172.67.74.46"]);
        assert_eq!(plan.creates, vec!["104.26.1.10"]);
        assert!(plan.updates.is_empty());
        assert!(plan.deletes.is_empty());
    }
}

//! Tailscale Integration Manager.
//!
//! Wraps the *installed* Tailscale CLI with read-only commands (`status --json`, `ip -4`,
//! `ping`, `netcheck`). No shell is ever involved, only fixed argument lists; the binary path
//! is taken from `CINEMA_TAILSCALE_BIN` (tests / custom installs) or from `PATH`. The manager
//! never changes tailnet settings, login state, exit nodes, routes or firewall rules.

use std::net::IpAddr;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

pub const DEFAULT_CLI_TIMEOUT_MS: u64 = 4_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleDevice {
    pub key: String,
    pub name: String,
    pub dns_name: Option<String>,
    pub ipv4: Option<String>,
    pub ipv6: Option<String>,
    pub os: Option<String>,
    pub online: bool,
    pub active: bool,
    pub relay: Option<String>,
    pub is_self: bool,
    pub tags: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleState {
    NotInstalled,
    NotRunning,
    NeedsLogin,
    Running,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatus {
    pub state: Option<TailscaleState>,
    pub installed: bool,
    pub backend_state: String,
    pub self_ip: Option<String>,
    pub self_dns_name: Option<String>,
    pub magic_dns_suffix: Option<String>,
    pub devices: Vec<TailscaleDevice>,
    pub error: Option<String>,
}

impl TailscaleStatus {
    pub fn state(&self) -> TailscaleState {
        self.state.unwrap_or(TailscaleState::Unknown)
    }
    pub fn is_ready(&self) -> bool {
        self.state() == TailscaleState::Running && self.self_ip.is_some()
    }
    pub fn hint(&self) -> &'static str {
        match self.state() {
            TailscaleState::NotInstalled => "Tailscale نصب نیست؛ برای تماشای مشترک از راه دور آن را نصب و وارد حساب خود شوید.",
            TailscaleState::NotRunning => "سرویس Tailscale در حال اجرا نیست. آن را روشن کنید (مثلاً: sudo systemctl start tailscaled).",
            TailscaleState::NeedsLogin => "Tailscale وارد حساب نشده است. دستور «tailscale up» را در ترمینال اجرا کنید.",
            TailscaleState::Running => "Tailscale متصل است.",
            TailscaleState::Unknown => "وضعیت Tailscale مشخص نیست.",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PingRoute {
    Direct,
    Relay,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PingResult {
    pub reachable: bool,
    pub route: Option<PingRoute>,
    pub relay: Option<String>,
    pub rtt_ms: Option<f64>,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct NetcheckSummary {
    pub udp: Option<bool>,
    pub ipv4: Option<bool>,
    pub ipv6: Option<bool>,
    pub mapping_varies: Option<bool>,
    pub preferred_derp: Option<String>,
    pub latency_ms: Option<f64>,
    pub summary: String,
}

#[derive(Clone, Debug, Default)]
pub struct TailscaleCli {
    pub binary: String,
    pub timeout: Duration,
}

/// Well-known install locations checked when `tailscale` is not found on PATH. GUI apps on
/// macOS do not inherit the shell PATH, so a Homebrew install (`/opt/homebrew/bin`, `/usr/local/bin`)
/// or the standalone app bundle would otherwise look "not installed".
fn fallback_binary_paths() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &[
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/Applications/Tailscale.app/Contents/MacOS/tailscale",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "C:\\Program Files\\Tailscale\\tailscale.exe",
            "C:\\Program Files (x86)\\Tailscale\\tailscale.exe",
        ]
    } else {
        &["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/snap/bin/tailscale", "/usr/sbin/tailscale"]
    }
}

fn resolve_binary() -> String {
    if let Ok(p) = std::env::var("CINEMA_TAILSCALE_BIN") {
        if !p.trim().is_empty() {
            return p;
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join("tailscale").is_file() || dir.join("tailscale.exe").is_file() {
                return "tailscale".to_string();
            }
        }
    }
    for cand in fallback_binary_paths() {
        if std::path::Path::new(cand).is_file() {
            return (*cand).to_string();
        }
    }
    "tailscale".to_string()
}

impl TailscaleCli {
    pub fn new() -> Self {
        let binary = resolve_binary();
        Self { binary, timeout: Duration::from_millis(DEFAULT_CLI_TIMEOUT_MS) }
    }

    pub fn with_binary(binary: impl Into<String>, timeout_ms: u64) -> Self {
        Self { binary: binary.into(), timeout: Duration::from_millis(timeout_ms) }
    }

    /// Run the CLI with a fixed argument list. Returns (success, stdout, stderr).
    async fn run(&self, args: &[&str]) -> Result<(bool, String, String), String> {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let fut = cmd.output();
        match tokio::time::timeout(self.timeout, fut).await {
            Err(_) => Err("timeout".into()),
            Ok(Err(e)) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Err("not_installed".into())
                } else {
                    Err(format!("spawn_failed: {e}"))
                }
            }
            Ok(Ok(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                // Never return more than 1 MiB of CLI output.
                let cap = |s: &str| s.chars().take(1_000_000).collect::<String>();
                Ok((out.status.success(), cap(&stdout), cap(&stderr)))
            }
        }
    }

    /// `tailscale status --json` parsed tolerantly (field names / optional fields never panic).
    pub async fn status(&self) -> TailscaleStatus {
        let mut st = TailscaleStatus { installed: true, ..Default::default() };
        match self.run(&["status", "--json"]).await {
            Err(e) if e == "not_installed" => {
                st.installed = false;
                st.state = Some(TailscaleState::NotInstalled);
                st.error = None;
                return st;
            }
            Err(e) => {
                st.state = Some(TailscaleState::Unknown);
                st.error = Some(e);
                return st;
            }
            Ok((_ok, stdout, stderr)) => {
                // `tailscale status --json` exits non-zero when not logged in / stopped but
                // still prints a valid JSON document, so parse regardless of the exit code.
                match serde_json::from_str::<serde_json::Value>(&stdout) {
                    Ok(v) => {
                        parse_status_json(&v, &mut st);
                        st.state = Some(classify_state(&st));
                    }
                    Err(_) => {
                        let low = format!("{stdout} {} {stderr}", stderr).to_ascii_lowercase();
                        st.state = Some(classify_state(&st));
                        if st.state == Some(TailscaleState::Running) {
                            st.state = Some(TailscaleState::Unknown);
                        }
                        if low.contains("failed to connect to local tailscaled") || low.contains("is tailscaled running") {
                            st.state = Some(TailscaleState::NotRunning);
                        }
                        st.error = Some(stderr.trim().chars().take(300).collect());
                    }
                }
            }
        }
        st
    }

    /// `tailscale ip -4` → the first IPv4 address (validated as an IP).
    pub async fn ipv4(&self) -> Option<String> {
        match self.run(&["ip", "-4"]).await {
            Ok((true, stdout, _)) => stdout.lines().map(|l| l.trim()).find(|l| l.parse::<IpAddr>().is_ok()).map(|s| s.to_string()),
            _ => None,
        }
    }

    /// `tailscale ping -c 3 --timeout=3s <target>` — returns the route actually observed.
    pub async fn ping(&self, target: &str) -> PingResult {
        let mut res = PingResult::default();
        if !is_valid_ping_target(target) {
            res.summary = "invalid target".into();
            return res;
        }
        match self.run(&["ping", "-c", "3", "--timeout=3s", "--until-direct=false", target]).await {
            Err(e) => {
                res.summary = e;
                return res;
            }
            Ok((ok, stdout, stderr)) => {
                for line in stdout.lines().chain(stderr.lines()) {
                    let l = line.trim();
                    if l.is_empty() {
                        continue;
                    }
                    let low = l.to_ascii_lowercase();
                    if low.starts_with("pong from") {
                        res.reachable = true;
                        if let Some(idx) = low.find(" via ") {
                            let via = l[idx + 5..].trim();
                            if via.to_ascii_lowercase().starts_with("derp") {
                                res.route = Some(PingRoute::Relay);
                                res.relay = via.split_whitespace().next().map(|s| s.to_string());
                            } else {
                                res.route = Some(PingRoute::Direct);
                            }
                        }
                        if let Some(ms) = parse_ms_at_end(l) {
                            res.rtt_ms = Some(res.rtt_ms.map_or(ms, |old: f64| old.min(ms)));
                        }
                    }
                }
                if res.reachable && res.route.is_none() {
                    res.route = Some(PingRoute::Unknown);
                }
                res.summary = stdout.lines().last().unwrap_or("").trim().chars().take(200).collect();
                if !res.reachable {
                    res.summary = (if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() }).chars().take(200).collect();
                    if res.summary.is_empty() {
                        res.summary = format!("no response (exit ok={ok})");
                    }
                }
            }
        }
        res
    }

    /// `tailscale netcheck` text output → a small summary.
    pub async fn netcheck(&self) -> NetcheckSummary {
        let mut s = NetcheckSummary::default();
        match self.run(&["netcheck"]).await {
            Ok((_ok, stdout, stderr)) => {
                for line in stdout.lines().chain(stderr.lines()) {
                    let l = line.trim().trim_start_matches(['*', '-', ' ', '\t']).trim();
                    let low = l.to_ascii_lowercase();
                    if low.starts_with("udp:") {
                        s.udp = Some(low.contains("true"));
                    } else if low.starts_with("ipv4:") {
                        s.ipv4 = Some(low.contains("yes"));
                    } else if low.starts_with("ipv6:") {
                        s.ipv6 = Some(low.contains("yes"));
                    } else if low.starts_with("mapping") || low.starts_with("portmap") {
                        s.mapping_varies = Some(low.contains("true"));
                    } else if low.starts_with("nearest derp") {
                        s.preferred_derp = l.split(':').nth(1).map(|x| x.trim().split_whitespace().next().unwrap_or("").to_string());
                    } else if low.starts_with("derp latency") || low.starts_with("latency") {
                        if let Some(ms) = parse_ms_at_end(l) {
                            s.latency_ms = Some(ms);
                        }
                    }
                }
                s.summary = stdout.chars().take(400).collect();
            }
            Err(e) => s.summary = e,
        }
        s
    }
}

fn parse_status_json(v: &serde_json::Value, st: &mut TailscaleStatus) {
    st.backend_state = v.get("BackendState").and_then(|x| x.as_str()).unwrap_or("").to_string();
    st.magic_dns_suffix = v.get("MagicDNSSuffix").and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string());
    if let Some(me) = v.get("Self") {
        let dev = parse_device(me, "", true);
        st.self_ip = dev.ipv4.clone();
        st.self_dns_name = dev.dns_name.clone().or_else(|| dev.name.clone().into());
        st.devices.push(dev);
    }
    if let Some(peers) = v.get("Peer").and_then(|p| p.as_object()) {
        for (key, p) in peers {
            st.devices.push(parse_device(p, key, false));
        }
    }
    st.devices.sort_by(|a, b| b.is_self.cmp(&a.is_self).then(b.online.cmp(&a.online)).then(a.name.cmp(&b.name)));
}

fn parse_device(v: &serde_json::Value, key: &str, is_self: bool) -> TailscaleDevice {
    let ips: Vec<String> = v.get("TailscaleIPs").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
    let ipv4 = ips.iter().find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok()).cloned();
    let ipv6 = ips.iter().find(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok()).cloned();
    let dns_name = v.get("DNSName").and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.trim_end_matches('.').to_string());
    let name = v
        .get("HostName")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(|| dns_name.clone())
        .unwrap_or_else(|| key.chars().take(12).collect());
    TailscaleDevice {
        key: key.to_string(),
        name,
        dns_name,
        ipv4,
        ipv6,
        os: v.get("OS").and_then(|x| x.as_str()).map(|s| s.to_string()),
        online: v.get("Online").and_then(|x| x.as_bool()).unwrap_or(is_self),
        active: v.get("Active").and_then(|x| x.as_bool()).unwrap_or(false),
        relay: v.get("Relay").and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(|s| s.to_string()),
        is_self,
        tags: v.get("Tags").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|t| t.as_str().map(|s| s.to_string())).collect()).unwrap_or_default(),
    }
}

fn classify_state(st: &TailscaleStatus) -> TailscaleState {
    match st.backend_state.as_str() {
        "Running" => TailscaleState::Running,
        "NeedsLogin" | "NeedsMachineAuth" | "NoState" => TailscaleState::NeedsLogin,
        "Stopped" => TailscaleState::NotRunning,
        "Starting" => TailscaleState::NotRunning,
        _ => {
            if st.self_ip.is_some() {
                TailscaleState::Running
            } else if st.backend_state.is_empty() {
                TailscaleState::NotRunning
            } else {
                TailscaleState::NeedsLogin
            }
        }
    }
}

fn parse_ms_at_end(line: &str) -> Option<f64> {
    // Examples: "... in 23ms", "... in 1.2s", "... in 1m2s" (rare).
    let idx = line.rfind(" in ")?;
    let tail = line[idx + 4..].trim().trim_end_matches('.');
    let num: String = tail.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let v: f64 = num.parse().ok()?;
    if tail[num.len()..].starts_with("ms") {
        Some(v)
    } else if tail[num.len()..].starts_with('s') {
        Some(v * 1000.0)
    } else {
        None
    }
}

/// Guard for the only user-influenced CLI argument (`ping <target>`): an IP address or a
/// hostname containing only safe characters. Because we never use a shell, this is an extra
/// defence against argument injection (e.g. values starting with `-`).
pub fn is_valid_ping_target(target: &str) -> bool {
    if target.is_empty() || target.len() > 253 {
        return false;
    }
    if target.starts_with('-') {
        return false;
    }
    if target.parse::<IpAddr>().is_ok() {
        return true;
    }
    target.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) && !target.contains("..")
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS_JSON: &str = r#"{
      "BackendState": "Running",
      "MagicDNSSuffix": "tail1234.ts.net",
      "Self": {"HostName": "ali-laptop", "DNSName": "ali-laptop.tail1234.ts.net.", "TailscaleIPs": ["100.101.102.103", "fd7a:115c:a1e0::1"], "Online": true, "OS": "linux", "Relay": "fra", "Tags": null},
      "Peer": {
        "nodekey:abc": {"HostName": "sara-pc", "DNSName": "sara-pc.tail1234.ts.net.", "TailscaleIPs": ["100.101.102.104"], "Online": true, "Active": true, "OS": "windows", "Relay": "fra", "Tags": ["tag:family"]},
        "nodekey:def": {"HostName": "phone", "DNSName": "phone.tail1234.ts.net.", "TailscaleIPs": ["100.101.102.105", "fd7a:115c:a1e0::2"], "Online": false, "OS": "android", "Tags": null}
      }
    }"#;

    #[test]
    fn parses_real_status_json_shape() {
        let v: serde_json::Value = serde_json::from_str(STATUS_JSON).unwrap();
        let mut st = TailscaleStatus { installed: true, ..Default::default() };
        parse_status_json(&v, &mut st);
        st.state = Some(classify_state(&st));
        assert_eq!(st.state(), TailscaleState::Running);
        assert_eq!(st.self_ip.as_deref(), Some("100.101.102.103"));
        assert_eq!(st.self_dns_name.as_deref(), Some("ali-laptop.tail1234.ts.net"));
        assert_eq!(st.magic_dns_suffix.as_deref(), Some("tail1234.ts.net"));
        assert_eq!(st.devices.len(), 3);
        assert!(st.devices[0].is_self);
        let sara = st.devices.iter().find(|d| d.name == "sara-pc").unwrap();
        assert_eq!(sara.ipv4.as_deref(), Some("100.101.102.104"));
        assert!(sara.online && sara.active);
        assert_eq!(sara.tags, vec!["tag:family".to_string()]);
        let phone = st.devices.iter().find(|d| d.name == "phone").unwrap();
        assert!(!phone.online);
        assert_eq!(phone.ipv6.as_deref(), Some("fd7a:115c:a1e0::2"));
        assert!(st.is_ready());
    }

    #[test]
    fn classifies_non_running_states_and_missing_fields() {
        let v: serde_json::Value = serde_json::from_str(r#"{"BackendState":"NeedsLogin"}"#).unwrap();
        let mut st = TailscaleStatus { installed: true, ..Default::default() };
        parse_status_json(&v, &mut st);
        st.state = Some(classify_state(&st));
        assert_eq!(st.state(), TailscaleState::NeedsLogin);
        let v2: serde_json::Value = serde_json::from_str(r#"{"BackendState":"Stopped"}"#).unwrap();
        let mut st2 = TailscaleStatus { installed: true, ..Default::default() };
        parse_status_json(&v2, &mut st2);
        assert_eq!(classify_state(&st2), TailscaleState::NotRunning);
        // Tolerates arbitrary/renamed fields
        let v3: serde_json::Value = serde_json::from_str(r#"{"SomethingNew": 1}"#).unwrap();
        let mut st3 = TailscaleStatus { installed: true, ..Default::default() };
        parse_status_json(&v3, &mut st3);
        assert_eq!(classify_state(&st3), TailscaleState::NotRunning);
    }

    #[test]
    fn ping_line_parsing() {
        assert_eq!(parse_ms_at_end("pong from sara-pc (100.101.102.104) via 192.168.1.5:41641 in 23ms"), Some(23.0));
        assert_eq!(parse_ms_at_end("pong from sara-pc (100.101.102.104) via DERP(fra) in 112ms"), Some(112.0));
        assert_eq!(parse_ms_at_end("pong from sara-pc (100.101.102.104) via DERP(fra) in 1.2s"), Some(1200.0));
        assert_eq!(parse_ms_at_end("no pong"), None);
    }

    #[test]
    fn ping_target_validation_blocks_injection() {
        assert!(is_valid_ping_target("100.101.102.104"));
        assert!(is_valid_ping_target("sara-pc.tail1234.ts.net"));
        assert!(is_valid_ping_target("fd7a:115c:a1e0::1"));
        assert!(!is_valid_ping_target("--help"));
        assert!(!is_valid_ping_target("-c"));
        assert!(!is_valid_ping_target("host; rm -rf /"));
        assert!(!is_valid_ping_target(""));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_wrapper_runs_fake_binary_and_parses_outputs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("cinema-ts-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("tailscale");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  status) cat <<'JSON'\n{STATUS_JSON}\nJSON\n  ;;\n  ip) echo 100.101.102.103 ;;\n  ping) echo \"pong from sara-pc (100.101.102.104) via DERP(fra) in 42ms\" ;;\n  netcheck) printf 'Report:\\n\\t* UDP: true\\n\\t* IPv4: yes, 1.2.3.4:41641\\n\\t* Nearest DERP: Frankfurt\\n' ;;\n  *) exit 1 ;;\nesac\n"
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let cli = TailscaleCli::with_binary(script.to_string_lossy(), 3_000);
        let st = cli.status().await;
        assert!(st.installed);
        assert_eq!(st.state(), TailscaleState::Running);
        assert_eq!(st.self_ip.as_deref(), Some("100.101.102.103"));
        assert_eq!(cli.ipv4().await.as_deref(), Some("100.101.102.103"));
        let ping = cli.ping("sara-pc.tail1234.ts.net").await;
        assert!(ping.reachable);
        assert_eq!(ping.route, Some(PingRoute::Relay));
        assert_eq!(ping.relay.as_deref(), Some("DERP(fra)"));
        assert_eq!(ping.rtt_ms, Some(42.0));
        let nc = cli.netcheck().await;
        assert_eq!(nc.udp, Some(true));
        assert_eq!(nc.ipv4, Some(true));
        assert_eq!(nc.preferred_derp.as_deref(), Some("Frankfurt"));
        // Invalid target never reaches the CLI.
        let bad = cli.ping("--help").await;
        assert!(!bad.reachable);
        assert_eq!(bad.summary, "invalid target");

        // Missing binary is reported as NotInstalled, not as a crash.
        let missing = TailscaleCli::with_binary(dir.join("does-not-exist").to_string_lossy(), 1_000);
        let st_missing = missing.status().await;
        assert!(!st_missing.installed);
        assert_eq!(st_missing.state(), TailscaleState::NotInstalled);
        std::fs::remove_dir_all(&dir).ok();
    }
}

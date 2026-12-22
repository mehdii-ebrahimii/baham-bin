//! In-app Tailscale installer (Ubuntu/Debian) with download + install progress, plus a guided
//! login flow (`tailscale up`).
//!
//! Trust model (see docs/THREAT_MODEL.md):
//! - Only the local user can start it (Tauri commands are reachable from the local webview only;
//!   nothing in the guest/host sync protocol can invoke them).
//! - Packages come from Tailscale's signed apt repository (official `pkgs.tailscale.com`, or the
//!   USTC mirror of the same repository when the official host is unreachable). HTTPS certificate
//!   validation is always on (rustls + webpki roots); an honest-but-curious mirror cannot forge
//!   content because the chain is verified: archive signing key fingerprint (pinned below) →
//!   `gpgv` on InRelease → SHA-256 of Packages.gz from InRelease → SHA-256 of the .deb from the
//!   signed Packages index.
//! - Elevation uses `pkexec` running one generated, fixed root script (install keyring + apt
//!   source list, `apt-get install` the verified .deb, `systemctl enable --now tailscaled`,
//!   `tailscale set --operator=<desktop user>`). No data received from the network is ever passed
//!   to a shell; the root script receives only our private work directory path and the username.
//! - Login runs the installed `tailscale up` CLI, extracts the `https://login.tailscale.com/a/…`
//!   URL from its output, validates it and (only on explicit user action) opens it with xdg-open.
//!   No Tailscale credentials are ever seen or stored by the app.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

pub const EVENT: &str = "app://tailscale-install";
/// Tailscale Inc. package repository signing key fingerprint (RSA-4096, see `KEYRING_DEB`).
pub const KEY_FPR: &str = "2596A99EAAB33821893C0A79458CA832957F5868";
pub const KEYRING_DEB: &str = "tailscale-archive-keyring_1.35.181_all.deb";
pub const OFFICIAL_BASE: &str = "https://pkgs.tailscale.com/stable";
pub const MIRROR_BASE: &str = "https://mirrors.ustc.edu.cn/tailscale";
/// Optional documented override (alternate mirror of the same signed repository).
pub const REPO_ENV: &str = "BAHAM_TS_REPO_BASE";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TsInstallUi {
    /// idle | preparing | metadata | downloading | verifying | installing | configuring | done |
    /// login | connected | error
    pub phase: String,
    pub active: bool,
    pub detail: String,
    pub error: Option<String>,
    pub download_percent: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub install_percent: f64,
    /// official | mirror | custom
    pub source: Option<String>,
    pub version: Option<String>,
    pub login_url: Option<String>,
}

impl Default for TsInstallUi {
    fn default() -> Self {
        Self {
            phase: "idle".into(),
            active: false,
            detail: String::new(),
            error: None,
            download_percent: 0.0,
            downloaded_bytes: 0,
            total_bytes: 0,
            install_percent: 0.0,
            source: None,
            version: None,
            login_url: None,
        }
    }
}

pub struct Installer {
    ui: Mutex<TsInstallUi>,
    busy: AtomicBool,
    cancel_login: AtomicBool,
}

/// Managed Tauri state for the installer / login tasks.
#[derive(Clone)]
pub struct InstallerState(pub Arc<Installer>);

impl InstallerState {
    pub fn new() -> Self {
        Self(Arc::new(Installer {
            ui: Mutex::new(TsInstallUi::default()),
            busy: AtomicBool::new(false),
            cancel_login: AtomicBool::new(false),
        }))
    }
}

impl Default for InstallerState {
    fn default() -> Self {
        Self::new()
    }
}

fn push(app: &AppHandle, inst: &Arc<Installer>, f: impl FnOnce(&mut TsInstallUi)) {
    let snap = {
        let mut g = inst.ui.lock().unwrap();
        f(&mut g);
        g.clone()
    };
    let _ = app.emit(EVENT, snap);
}

// ---------------------------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------------------------

#[tauri::command]
pub fn tailscale_install_status(state: State<'_, InstallerState>) -> TsInstallUi {
    state.0.ui.lock().unwrap().clone()
}

#[tauri::command]
pub async fn tailscale_install_start(app: AppHandle, state: State<'_, InstallerState>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        start_install(app, state.0.clone()).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (app, state);
        Err("نصب خودکار Tailscale فقط روی لینوکس (Ubuntu/Debian) پشتیبانی می‌شود.".into())
    }
}

#[tauri::command]
pub async fn tailscale_login_start(app: AppHandle, state: State<'_, InstallerState>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        start_login(app, state.0.clone()).await
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (app, state);
        Err("ورود خودکار Tailscale فقط روی لینوکس پشتیبانی می‌شود.".into())
    }
}

#[tauri::command]
pub fn tailscale_login_cancel(state: State<'_, InstallerState>) {
    state.0.cancel_login.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn tailscale_login_open(url: String) -> Result<(), String> {
    if !is_login_url(&url) {
        return Err("نشانی ورود معتبر نیست.".into());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("باز کردن مرورگر ناموفق بود: {e}"))?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = url;
        Err("باز کردن مرورگر فقط روی لینوکس پشتیبانی می‌شود.".into())
    }
}

// ---------------------------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------------------------

/// Parse `/etc/os-release` (`KEY=VALUE`, optional single/double quotes).
pub fn parse_os_release(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches('"').trim_matches('\'').to_string();
            map.insert(k.trim().to_string(), v);
        }
    }
    map
}

/// Debian architecture name for a Rust target arch.
pub fn deb_arch(rust_arch: &str) -> Option<&'static str> {
    match rust_arch {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        "arm" => Some("armhf"),
        "x86" => Some("i386"),
        "riscv64" => Some("riscv64"),
        _ => None,
    }
}

fn version_parts(v: &str) -> Vec<(u64, String)> {
    // Split into digit / non-digit runs; digit runs compare numerically, others lexically.
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut cur_digit: Option<bool> = None;
    for ch in v.chars() {
        let is_d = ch.is_ascii_digit();
        if let Some(prev) = cur_digit {
            if prev != is_d {
                out.push(finish_part(&cur, prev));
                cur.clear();
            }
        }
        cur.push(ch);
        cur_digit = Some(is_d);
    }
    if let Some(prev) = cur_digit {
        out.push(finish_part(&cur, prev));
    }
    out
}

fn finish_part(s: &str, digits: bool) -> (u64, String) {
    if digits {
        (s.parse::<u64>().unwrap_or(0), String::new())
    } else {
        (0, s.to_ascii_lowercase())
    }
}

/// Compare two Debian-ish version strings (numeric runs numerically, others lexically).
pub fn cmp_versions(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let pa = version_parts(a);
    let pb = version_parts(b);
    for i in 0..pa.len().max(pb.len()) {
        let x = pa.get(i);
        let y = pb.get(i);
        let ord = match (x, y) {
            (None, None) => Ordering::Equal,
            (None, Some(y)) => (0u64, String::new()).cmp(y),
            (Some(x), None) => x.cmp(&(0u64, String::new())),
            (Some(x), Some(y)) => x.cmp(y),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// One stanza of a `Packages` index (only the fields we need).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageEntry {
    pub package: String,
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
}

/// Pick the newest `Package: tailscale` stanza from a decompressed `Packages` index.
pub fn pick_tailscale(packages_text: &str) -> Option<PackageEntry> {
    let mut best: Option<PackageEntry> = None;
    let mut cur: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let flush = |cur: &mut std::collections::HashMap<String, String>, best: &mut Option<PackageEntry>| {
        if cur.get("Package").map(String::as_str) == Some("tailscale") {
            if let (Some(version), Some(filename), Some(sha256)) = (cur.get("Version"), cur.get("Filename"), cur.get("SHA256")) {
                let size = cur.get("Size").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let cand = PackageEntry {
                    package: "tailscale".into(),
                    version: version.clone(),
                    filename: filename.clone(),
                    sha256: sha256.to_ascii_lowercase(),
                    size,
                };
                let newer = match best.as_ref() {
                    None => true,
                    Some(b) => cmp_versions(&cand.version, &b.version) == std::cmp::Ordering::Greater,
                };
                if newer {
                    *best = Some(cand);
                }
            }
        }
        cur.clear();
    };
    for line in packages_text.lines() {
        if line.trim().is_empty() {
            flush(&mut cur, &mut best);
        } else if let Some((k, v)) = line.split_once(':') {
            if !line.starts_with(' ') && !line.starts_with('\t') {
                cur.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    flush(&mut cur, &mut best);
    best
}

/// Look up `(sha256, size)` of a file in the `SHA256:` section of a Release/InRelease file.
pub fn inrelease_sha256(text: &str, wanted_path: &str) -> Option<(String, u64)> {
    let mut in_sha256 = false;
    for line in text.lines() {
        if !in_sha256 {
            if line.trim() == "SHA256:" {
                in_sha256 = true;
            }
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        // A new header (no leading whitespace, ends with ':') ends the SHA256 section.
        if !line.starts_with(' ') && !line.starts_with('\t') {
            break;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() == 3 && toks[0].len() == 64 && toks[0].chars().all(|c| c.is_ascii_hexdigit()) && toks[2] == wanted_path {
            let size = toks[1].parse::<u64>().ok()?;
            return Some((toks[0].to_ascii_lowercase(), size));
        }
    }
    None
}

pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// Whether a repository base URL is acceptable: HTTPS everywhere, plain HTTP only for loopback
/// (used by local mirrors / tests; signature verification still applies).
pub fn is_valid_base_url(url: &str) -> bool {
    if url.is_empty() || url.len() > 300 {
        return false;
    }
    let ok_scheme = url.starts_with("https://") || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost");
    if !ok_scheme {
        return false;
    }
    url.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '~' | ':' | '/' | '@' | '%' | '+' | '=' | '&' | '?' | '#' | '[' | ']'))
}

/// Tailscale interactive login URL (`https://login.tailscale.com/a/<id>`).
pub fn is_login_url(url: &str) -> bool {
    match url.strip_prefix("https://login.tailscale.com/a/") {
        Some(rest) => !rest.is_empty() && rest.len() <= 128 && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        None => false,
    }
}

fn extract_login_url(line: &str) -> Option<String> {
    let idx = line.find("https://login.tailscale.com/")?;
    let rest = &line[idx..];
    let end = rest.find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == ')').unwrap_or(rest.len());
    let url = &rest[..end];
    if is_login_url(url) {
        Some(url.to_string())
    } else {
        None
    }
}

/// Strip ANSI escapes / control characters and trim, for safe display of child output.
pub fn clean_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI sequence ESC [ ... final-byte
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() && c != '\t' {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    if trimmed.chars().count() > 260 {
        let t: String = trimmed.chars().take(260).collect();
        format!("{t}…")
    } else {
        trimmed.to_string()
    }
}

pub fn valid_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_codename(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

// ---------------------------------------------------------------------------------------------
// Linux implementation
// ---------------------------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    use crate::state::AppState;

    #[derive(Clone, Debug)]
    pub(super) struct Platform {
        pub(super) repo: String,
        pub(super) codename: String,
        pub(super) arch: String,
        pub(super) user: String,
        pub(super) pkexec: PathBuf,
        pub(super) bash: PathBuf,
        pub(super) gpg: PathBuf,
        pub(super) gpgv: PathBuf,
        pub(super) dpkg_deb: PathBuf,
    }

    pub(super) fn find_tool(name: &str) -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        for d in ["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/usr/local/bin"] {
            let p = PathBuf::from(d);
            if !dirs.iter().any(|x| x == &p) {
                dirs.push(p);
            }
        }
        for d in dirs {
            let cand = d.join(name);
            if let Ok(md) = std::fs::metadata(&cand) {
                if md.is_file() && md.permissions().mode() & 0o111 != 0 {
                    return Some(cand);
                }
            }
        }
        None
    }

    fn current_user() -> Option<String> {
        if let Ok(u) = std::env::var("USER") {
            if valid_username(u.trim()) {
                return Some(u.trim().to_string());
            }
        }
        if let Ok(u) = std::env::var("LOGNAME") {
            if valid_username(u.trim()) {
                return Some(u.trim().to_string());
            }
        }
        let out = std::process::Command::new("id").arg("-un").output().ok()?;
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if valid_username(&name) {
            Some(name)
        } else {
            None
        }
    }

    pub(super) fn detect_platform() -> Result<Platform, String> {
        let osr = std::fs::read_to_string("/etc/os-release")
            .map_err(|_| "فایل /etc/os-release پیدا نشد؛ نصب خودکار Tailscale فقط روی Ubuntu/Debian پشتیبانی می‌شود.".to_string())?;
        let map = parse_os_release(&osr);
        let id = map.get("ID").cloned().unwrap_or_default();
        let like = map.get("ID_LIKE").cloned().unwrap_or_default();
        let repo = if id == "ubuntu" || like.split_whitespace().any(|s| s == "ubuntu") {
            "ubuntu"
        } else if id == "debian" || like.split_whitespace().any(|s| s == "debian") {
            "debian"
        } else {
            return Err(format!(
                "توزیع «{}» برای نصب خودکار پشتیبانی نمی‌شود؛ این قابلیت فقط روی Ubuntu/Debian کار می‌کند.",
                if id.is_empty() { "ناشناخته" } else { &id }
            ));
        };
        let codename = map
            .get("VERSION_CODENAME")
            .or_else(|| map.get("UBUNTU_CODENAME"))
            .cloned()
            .unwrap_or_default();
        if !valid_codename(&codename) {
            return Err("نسخهٔ توزیع (codename) تشخیص داده نشد.".into());
        }
        let arch = deb_arch(std::env::consts::ARCH).ok_or_else(|| format!("معماری «{}» پشتیبانی نمی‌شود.", std::env::consts::ARCH))?.to_string();
        let mut tools: Vec<(&str, PathBuf)> = Vec::new();
        for name in ["pkexec", "bash", "apt-get", "dpkg-deb", "gpg", "gpgv", "systemctl"] {
            match find_tool(name) {
                Some(p) => tools.push((name, p)),
                None => return Err(format!("ابزار لازم «{name}» روی سیستم پیدا نشد؛ نصب خودکار ممکن نیست.")),
            }
        }
        let tool = |n: &str| tools.iter().find(|(k, _)| *k == n).map(|(_, p)| p.clone()).unwrap();
        let user = current_user().ok_or_else(|| "نام کاربری تشخیص داده نشد.".to_string())?;
        Ok(Platform {
            repo: repo.to_string(),
            codename,
            arch,
            user,
            pkexec: tool("pkexec"),
            bash: tool("bash"),
            gpg: tool("gpg"),
            gpgv: tool("gpgv"),
            dpkg_deb: tool("dpkg-deb"),
        })
    }

    fn candidate_bases(plat: &Platform) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = Vec::new();
        if let Ok(b) = std::env::var(REPO_ENV) {
            let b = b.trim().trim_end_matches('/').to_string();
            if is_valid_base_url(&b) {
                v.push(("custom".into(), b));
            }
        }
        v.push(("official".into(), format!("{OFFICIAL_BASE}/{}", plat.repo)));
        v.push(("mirror".into(), format!("{MIRROR_BASE}/{}", plat.repo)));
        v
    }

    fn http_client() -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .user_agent(format!("BahamBin/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(8))
            .build()
            .map_err(|e| format!("ساخت کلاینت HTTPS ناموفق بود: {e}"))
    }

    async fn fetch_bytes(client: &reqwest::Client, url: &str, timeout: Duration) -> Result<Vec<u8>, String> {
        let r = client.get(url).timeout(timeout).send().await.map_err(|e| format!("{e}"))?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        let b = r.bytes().await.map_err(|e| format!("{e}"))?;
        Ok(b.to_vec())
    }

    fn make_workdir() -> Result<PathBuf, String> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("baham-tailscale-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("ساخت پوشهٔ موقت ناموفق بود: {e}"))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("تنظیم دسترسی پوشهٔ موقت ناموفق بود: {e}"))?;
        let gnupg = dir.join("gnupg");
        std::fs::create_dir_all(&gnupg).map_err(|e| format!("ساخت پوشهٔ موقت ناموفق بود: {e}"))?;
        std::fs::set_permissions(&gnupg, std::fs::Permissions::from_mode(0o700)).map_err(|e| format!("تنظیم دسترسی پوشهٔ موقت ناموفق بود: {e}"))?;
        Ok(dir)
    }

    async fn sha256_file(path: &Path) -> Result<(String, u64), String> {
        let p = path.to_path_buf();
        tauri::async_runtime::spawn_blocking(move || -> Result<(String, u64), String> {
            use sha2::{Digest, Sha256};
            let mut f = std::fs::File::open(&p).map_err(|e| format!("باز کردن فایل ناموفق بود: {e}"))?;
            let mut h = Sha256::new();
            let mut buf = vec![0u8; 1 << 16];
            let mut total: u64 = 0;
            loop {
                use std::io::Read;
                let n = f.read(&mut buf).map_err(|e| format!("خواندن فایل ناموفق بود: {e}"))?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
                total += n as u64;
            }
            Ok((hex(&h.finalize()), total))
        })
        .await
        .map_err(|e| format!("محاسبهٔ هش ناموفق بود: {e}"))?
    }

    async fn gpg_fingerprint(plat: &Platform, workdir: &Path, keyring: &Path) -> Result<String, String> {
        let out = Command::new(&plat.gpg)
            .arg("--homedir")
            .arg(workdir.join("gnupg"))
            .args(["--batch", "--no-tty", "--show-keys", "--with-colons", "--with-fingerprint"])
            .arg(keyring)
            .output()
            .await
            .map_err(|e| format!("اجرای gpg ناموفق بود: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("fpr:") {
                let fields: Vec<&str> = rest.split(':').collect();
                if fields.len() >= 9 {
                    let fpr = fields[8].trim().to_ascii_uppercase();
                    if !fpr.is_empty() {
                        return Ok(fpr);
                    }
                }
            }
        }
        Err("خواندن اثر انگشت کلید امضا ناموفق بود.".into())
    }

    async fn gpgv_verify(plat: &Platform, workdir: &Path, keyring: &Path, file: &Path) -> Result<(), String> {
        let out = Command::new(&plat.gpgv)
            .arg("--homedir")
            .arg(workdir.join("gnupg"))
            .arg("--keyring")
            .arg(keyring)
            .arg(file)
            .output()
            .await
            .map_err(|e| format!("اجرای gpgv ناموفق بود: {e}"))?;
        if !out.status.success() {
            let err = clean_line(&String::from_utf8_lossy(&out.stderr));
            return Err(format!("امضای مخزن Tailscale معتبر نیست؛ نصب متوقف شد. ({err})"));
        }
        Ok(())
    }

    async fn extract_keyring_from_deb(plat: &Platform, workdir: &Path, deb_bytes: &[u8]) -> Result<Vec<u8>, String> {
        let deb_path = workdir.join("keyring.deb");
        let out_dir = workdir.join("keyring-x");
        std::fs::write(&deb_path, deb_bytes).map_err(|e| format!("ذخیرهٔ فایل کلید ناموفق بود: {e}"))?;
        let out = Command::new(&plat.dpkg_deb).arg("-x").arg(&deb_path).arg(&out_dir).output().await.map_err(|e| format!("اجرای dpkg-deb ناموفق بود: {e}"))?;
        let _ = std::fs::remove_file(&deb_path);
        if !out.status.success() {
            return Err("باز کردن بستهٔ کلید امضا ناموفق بود.".into());
        }
        let kr = out_dir.join("usr/share/keyrings/tailscale-archive-keyring.gpg");
        let bytes = std::fs::read(&kr).map_err(|_| "کلید امضا در بستهٔ کلید پیدا نشد.".to_string())?;
        let _ = std::fs::remove_dir_all(&out_dir);
        Ok(bytes)
    }

    async fn fetch_keyring(
        client: &reqwest::Client,
        base: &str,
        candidates: &[(String, String)],
        codename: &str,
        workdir: &Path,
        plat: &Platform,
    ) -> Result<Vec<u8>, String> {
        // 1) the keyring package from the repository pool (chosen base first, then the others)
        let mut bases: Vec<String> = vec![base.to_string()];
        for (_, b) in candidates {
            if !bases.contains(b) {
                bases.push(b.clone());
            }
        }
        for b in &bases {
            let url = format!("{b}/pool/{KEYRING_DEB}");
            if let Ok(bytes) = fetch_bytes(client, &url, Duration::from_secs(20)).await {
                if !bytes.is_empty() {
                    if let Ok(kr) = extract_keyring_from_deb(plat, workdir, &bytes).await {
                        return Ok(kr);
                    }
                }
            }
        }
        // 2) the official repository also publishes the keyring directly
        for b in &bases {
            let url = format!("{b}/{codename}.noarmor.gpg");
            if let Ok(bytes) = fetch_bytes(client, &url, Duration::from_secs(20)).await {
                if bytes.len() > 200 {
                    return Ok(bytes);
                }
            }
        }
        Err("دریافت کلید امضای مخزن Tailscale ناموفق بود.".into())
    }

    async fn stream_download(
        app: &AppHandle,
        inst: &Arc<Installer>,
        client: &reqwest::Client,
        url: &str,
        dest: &Path,
        expected_sha: &str,
        expected_size: u64,
        version: &str,
    ) -> Result<(), String> {
        use futures_util::StreamExt;
        use sha2::{Digest, Sha256};
        let resp = client.get(url).timeout(Duration::from_secs(3600)).send().await.map_err(|e| format!("اتصال برای دانلود ناموفق بود: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("دانلود بستهٔ Tailscale ناموفق بود (HTTP {}).", resp.status().as_u16()));
        }
        let total = if expected_size > 0 { expected_size } else { resp.content_length().unwrap_or(0) };
        let mut file = tokio::fs::File::create(dest).await.map_err(|e| format!("ساخت فایل بسته ناموفق بود: {e}"))?;
        let mut stream = resp.bytes_stream();
        let mut hasher = Sha256::new();
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("دانلود قطع شد: {e}"))?;
            file.write_all(&chunk).await.map_err(|e| format!("نوشتن فایل بسته ناموفق بود: {e}"))?;
            hasher.update(&chunk[..]);
            downloaded += chunk.len() as u64;
            if last_emit.elapsed() >= Duration::from_millis(100) {
                last_emit = Instant::now();
                let pct = if total > 0 { (downloaded as f64 / total as f64 * 100.0).clamp(0.0, 100.0) } else { 0.0 };
                push(app, inst, |u| {
                    u.download_percent = pct;
                    u.downloaded_bytes = downloaded;
                    u.total_bytes = total;
                    u.detail = format!("در حال دانلود Tailscale {version} — {:.1} از {:.1} مگابایت", downloaded as f64 / 1e6, total as f64 / 1e6);
                });
            }
        }
        file.flush().await.map_err(|e| format!("نوشتن فایل بسته ناموفق بود: {e}"))?;
        drop(file);
        let got = hex(&hasher.finalize());
        if !got.eq_ignore_ascii_case(expected_sha) {
            let _ = tokio::fs::remove_file(dest).await;
            return Err("سلامت بستهٔ دانلودشده با فهرست امضاشدهٔ مخزن مطابقت ندارد؛ نصب متوقف شد.".into());
        }
        push(app, inst, |u| {
            u.download_percent = 100.0;
            u.downloaded_bytes = if total > 0 { total } else { downloaded };
            u.total_bytes = if total > 0 { total } else { downloaded };
        });
        Ok(())
    }

    /// Classify one line of `apt-get`/`dpkg`/root-script output into (install %, detail, phase).
    pub(super) fn classify_install_line(line: &str, cur: f64) -> (f64, Option<&'static str>, Option<&'static str>) {
        let l = line.to_ascii_lowercase();
        if line.contains("TS_STAGE configuring") {
            (cur.max(95.0), Some("فعال‌سازی سرویس tailscaled و ثبت کاربر…"), Some("configuring"))
        } else if line.contains("TS_STAGE done") {
            (cur.max(99.0), None, None)
        } else if l.contains("preparing to unpack") {
            (cur.max(8.0), Some("آماده‌سازی نصب بسته…"), None)
        } else if l.contains("selecting previously") {
            (cur.max(5.0), None, None)
        } else if l.contains("unpacking") {
            (cur.max(35.0), Some("در حال باز کردن بستهٔ Tailscale…"), None)
        } else if l.contains("setting up") {
            (cur.max(78.0), Some("در حال پیکربندی و راه‌اندازی بسته…"), None)
        } else if l.contains("processing triggers") {
            (cur.max(92.0), Some("اجرای تریگرهای بسته‌ها…"), None)
        } else {
            (cur, None, None)
        }
    }

    async fn run_root_script(app: &AppHandle, inst: &Arc<Installer>, plat: &Platform, workdir: &Path) -> Result<(), String> {
        let script = workdir.join("install.sh");
        let mut cmd = Command::new(&plat.pkexec);
        cmd.arg(&plat.bash).arg(&script).arg(workdir).arg(&plat.user);
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        push(app, inst, |u| {
            u.phase = "installing".into();
            u.install_percent = 0.0;
            u.detail = "در انتظار تأیید مدیر سیستم — رمز مدیر را در پنجرهٔ احراز هویت سیستم‌عامل وارد کنید…".into();
        });
        let mut child = cmd.spawn().map_err(|e| format!("اجرای pkexec ناموفق بود: {e}"))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            readers.push(tauri::async_runtime::spawn(async move {
                let mut r = BufReader::new(out).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let _ = tx.send(l);
                }
            }));
        }
        if let Some(err) = child.stderr.take() {
            let tx = tx.clone();
            readers.push(tauri::async_runtime::spawn(async move {
                let mut r = BufReader::new(err).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let _ = tx.send(l);
                }
            }));
        }
        drop(tx);
        let mut percent: f64 = 0.0;
        let mut last_msgs: Vec<String> = Vec::new();
        while let Some(line) = rx.recv().await {
            let clean = clean_line(&line);
            if clean.is_empty() {
                continue;
            }
            if !clean.starts_with("TS_STAGE") {
                last_msgs.push(clean.clone());
                if last_msgs.len() > 3 {
                    last_msgs.remove(0);
                }
            }
            let (np, det, phase) = classify_install_line(&clean, percent);
            let changed = np != percent || det.is_some() || phase.is_some();
            percent = np;
            if changed {
                push(app, inst, |u| {
                    u.install_percent = np;
                    if let Some(ph) = phase {
                        u.phase = ph.into();
                    }
                    if let Some(d) = det {
                        u.detail = d.into();
                    }
                });
            }
        }
        for r in readers {
            let _ = r.await;
        }
        let status = child.wait().await.map_err(|e| format!("انتظار برای پایان نصب ناموفق بود: {e}"))?;
        if status.success() {
            push(app, inst, |u| u.install_percent = 100.0);
            return Ok(());
        }
        let code = status.code().unwrap_or(-1);
        if code == 126 || code == 127 {
            return Err("احراز هویت مدیر سیستم لغو یا رد شد. برای نصب، رمز مدیر سیستم را در پنجرهٔ احراز هویت وارد کنید.".into());
        }
        let tail = last_msgs.join(" | ");
        if tail.is_empty() {
            Err(format!("نصب بسته ناموفق بود (کد {code})."))
        } else {
            Err(format!("نصب بسته ناموفق بود (کد {code}): {tail}"))
        }
    }

    async fn run_install(app: &AppHandle, inst: &Arc<Installer>) {
        let result = run_install_inner(app, inst).await;
        match result {
            Ok(()) => {
                let version = inst.ui.lock().unwrap().version.clone().unwrap_or_default();
                push(app, inst, |u| {
                    u.phase = "done".into();
                    u.active = false;
                    u.error = None;
                    u.install_percent = 100.0;
                    u.download_percent = 100.0;
                    u.detail = format!(
                        "Tailscale {} نصب شد و سرویس tailscaled فعال است. برای اتصال به حساب، «ورود به حساب Tailscale» را بزنید.",
                        if version.is_empty() { "".into() } else { format!("نسخهٔ {version}") }
                    );
                });
                tracing::info!("tailscale installer: installed {}", version);
            }
            Err(msg) => {
                push(app, inst, |u| {
                    u.phase = "error".into();
                    u.active = false;
                    u.error = Some(msg.clone());
                    u.detail = "نصب Tailscale ناموفق بود.".into();
                });
                tracing::warn!("tailscale installer failed: {}", clean_line(&msg));
            }
        }
        inst.busy.store(false, Ordering::SeqCst);
    }

    async fn run_install_inner(app: &AppHandle, inst: &Arc<Installer>) -> Result<(), String> {
        let plat = detect_platform()?;
        push(app, inst, |u| {
            u.phase = "metadata".into();
            u.active = true;
            u.detail = "اتصال به مخزن Tailscale…".into();
        });

        let client = http_client()?;
        let candidates = candidate_bases(&plat);
        let mut chosen: Option<(String, String, Vec<u8>)> = None;
        let mut errors: Vec<String> = Vec::new();
        for (label, base) in &candidates {
            let url = format!("{base}/dists/{}/InRelease", plat.codename);
            match fetch_bytes(&client, &url, Duration::from_secs(12)).await {
                Ok(bytes) if !bytes.is_empty() => {
                    chosen = Some((label.clone(), base.clone(), bytes));
                    break;
                }
                Ok(_) => errors.push(format!("{label}: پاسخ خالی")),
                Err(e) => errors.push(format!("{label}: {e}")),
            }
        }
        let (source_label, base, inrelease) =
            chosen.ok_or_else(|| format!("اتصال به مخزن Tailscale ممکن نشد ({}). اتصال اینترنت را بررسی کنید.", errors.join("؛ ")))?;

        let workdir = make_workdir()?;
        let result = install_in_workdir(app, inst, &plat, &client, &source_label, &base, &candidates, &inrelease, &workdir).await;
        let _ = std::fs::remove_dir_all(&workdir);
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn install_in_workdir(
        app: &AppHandle,
        inst: &Arc<Installer>,
        plat: &Platform,
        client: &reqwest::Client,
        source_label: &str,
        base: &str,
        candidates: &[(String, String)],
        inrelease: &[u8],
        workdir: &Path,
    ) -> Result<(), String> {
        push(app, inst, |u| {
            u.source = Some(source_label.to_string());
            u.detail = "دریافت کلید امضا و تأیید هویت مخزن…".into();
        });

        // ---- keyring + InRelease signature (pinned Tailscale signing key fingerprint)
        let keyring_bytes = fetch_keyring(client, base, candidates, &plat.codename, workdir, plat).await?;
        let keyring_path = workdir.join("keyring.gpg");
        let inrelease_path = workdir.join("InRelease");
        std::fs::write(&keyring_path, &keyring_bytes).map_err(|e| format!("ذخیرهٔ کلید ناموفق بود: {e}"))?;
        std::fs::write(&inrelease_path, inrelease).map_err(|e| format!("ذخیرهٔ فهرست مخزن ناموفق بود: {e}"))?;
        let fpr = gpg_fingerprint(plat, workdir, &keyring_path).await?;
        if !fpr.eq_ignore_ascii_case(KEY_FPR) {
            return Err("کلید امضای مخزن با کلید رسمی Tailscale مطابقت ندارد؛ نصب متوقف شد.".into());
        }
        gpgv_verify(plat, workdir, &keyring_path, &inrelease_path).await?;
        tracing::info!("tailscale installer: repository signatures verified ({source_label})");

        // ---- Packages index (hash pinned by the signed InRelease)
        push(app, inst, |u| u.detail = "خواندن فهرست امضاشدهٔ بسته‌ها…".into());
        let inrelease_text = String::from_utf8_lossy(inrelease).into_owned();
        let index_path = format!("main/binary-{}/Packages.gz", plat.arch);
        let (want_sha, want_size) = inrelease_sha256(&inrelease_text, &index_path)
            .ok_or_else(|| "فهرست بسته‌ها در اطلاعات امضاشدهٔ مخزن پیدا نشد.".to_string())?;
        let index_url = format!("{base}/dists/{}/{}", plat.codename, index_path);
        let gz = fetch_bytes(client, &index_url, Duration::from_secs(30)).await.map_err(|e| format!("دریافت فهرست بسته‌ها ناموفق بود: {e}"))?;
        let got_sha = {
            use sha2::{Digest, Sha256};
            hex(&Sha256::digest(&gz))
        };
        if !got_sha.eq_ignore_ascii_case(&want_sha) || (want_size > 0 && gz.len() as u64 != want_size) {
            return Err("فهرست بسته‌ها با اطلاعات امضاشدهٔ مخزن مطابقت ندارد؛ نصب متوقف شد.".into());
        }
        let packages_text = {
            use std::io::Read;
            let mut d = flate2::read::GzDecoder::new(&gz[..]);
            let mut s = String::new();
            d.read_to_string(&mut s).map_err(|e| format!("باز کردن فهرست بسته‌ها ناموفق بود: {e}"))?;
            s
        };
        let entry = pick_tailscale(&packages_text).ok_or_else(|| "بستهٔ Tailscale در فهرست مخزن پیدا نشد.".to_string())?;
        push(app, inst, |u| {
            u.version = Some(entry.version.clone());
            u.phase = "downloading".into();
            u.detail = format!("نسخهٔ {} پیدا شد؛ شروع دانلود بسته…", entry.version);
            u.download_percent = 0.0;
            u.downloaded_bytes = 0;
            u.total_bytes = entry.size;
        });

        // ---- download with byte-level progress
        let dest = workdir.join("tailscale.deb");
        let url = format!("{base}/{}", entry.filename.trim_start_matches('/'));
        stream_download(app, inst, client, &url, &dest, &entry.sha256, entry.size, &entry.version).await?;

        // ---- verify + install (elevated, one fixed root script via pkexec)
        push(app, inst, |u| {
            u.phase = "verifying".into();
            u.detail = "تأیید سلامت بسته با فهرست امضاشده…".into();
        });
        let (deb_sha, deb_size) = sha256_file(&dest).await?;
        if !deb_sha.eq_ignore_ascii_case(&entry.sha256) || (entry.size > 0 && deb_size != entry.size) {
            return Err("سلامت بستهٔ Tailscale با فهرست امضاشدهٔ مخزن مطابقت ندارد؛ نصب متوقف شد.".into());
        }

        // Root script files (written by us, verified content).
        let script_path = workdir.join("install.sh");
        let script = r#"#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
KEYRING_DST=/usr/share/keyrings/tailscale-archive-keyring.gpg
LIST_DST=/etc/apt/sources.list.d/tailscale.list
install -D -m 0644 "$1/keyring.gpg" "$KEYRING_DST"
install -D -m 0644 "$1/tailscale.list" "$LIST_DST"
echo "TS_STAGE installing"
apt-get install -y -q --no-install-recommends -o Dpkg::Progress-Fancy=0 -o Dpkg::Use-Pty=0 "$1/tailscale.deb"
echo "TS_STAGE configuring"
systemctl enable --now tailscaled
if [ -n "${2:-}" ]; then /usr/bin/tailscale set --operator="$2" >/dev/null 2>&1 || true; fi
echo "TS_STAGE done"
"#;
        let list = format!("deb [signed-by=/usr/share/keyrings/tailscale-archive-keyring.gpg] {base} {} main\n", plat.codename);
        std::fs::write(&script_path, script).map_err(|e| format!("نوشتن اسکریپت نصب ناموفق بود: {e}"))?;
        std::fs::write(workdir.join("tailscale.list"), list).map_err(|e| format!("نوشتن فهرست مخزن ناموفق بود: {e}"))?;
        for p in [&script_path, &dest, &keyring_path] {
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(if p == &script_path || p == &dest { 0o755 } else { 0o644 }));
        }
        run_root_script(app, inst, plat, workdir).await?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Login (`tailscale up`) with the auth URL shown in-app
    // -----------------------------------------------------------------------------------------

    #[derive(Debug)]
    enum LoginOutcome {
        Connected(cinema_net::tailscale::TailscaleStatus),
        Cancelled,
        AccessDenied,
    }

    async fn drive_login_child(app: &AppHandle, inst: &Arc<Installer>, program: &Path, args: &[String]) -> Result<LoginOutcome, String> {
        let mut cmd = Command::new(program);
        for a in args {
            cmd.arg(a);
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| format!("اجرای دستور Tailscale ناموفق بود: {e}"))?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            let tx = tx.clone();
            readers.push(tauri::async_runtime::spawn(async move {
                let mut r = BufReader::new(out).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let _ = tx.send(l);
                }
            }));
        }
        if let Some(err) = child.stderr.take() {
            let tx = tx.clone();
            readers.push(tauri::async_runtime::spawn(async move {
                let mut r = BufReader::new(err).lines();
                while let Ok(Some(l)) = r.next_line().await {
                    let _ = tx.send(l);
                }
            }));
        }
        drop(tx);

        let started = Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_millis(1200));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut rx_open = true;
        let mut access_denied = false;
        let mut last_err: Option<String> = None;
        let mut url_emitted = false;

        let handle_line = |l: &str, access_denied: &mut bool, last_err: &mut Option<String>, url_emitted: &mut bool| {
            let clean = clean_line(l);
            if clean.is_empty() {
                return;
            }
            if !*url_emitted {
                if let Some(url) = extract_login_url(&clean) {
                    *url_emitted = true;
                    push(app, inst, |u| {
                        u.login_url = Some(url);
                        u.detail = "لینک ورود آماده است — «باز کردن در مرورگر» را بزنید و وارد حساب Tailscale شوید.".into();
                    });
                }
            }
            let lower = clean.to_ascii_lowercase();
            if lower.contains("access denied") || lower.contains("needs operator") {
                *access_denied = true;
            }
            if lower.contains("error") || lower.contains("failed") || lower.contains("denied") {
                *last_err = Some(clean);
            }
        };

        loop {
            tokio::select! {
                line = rx.recv(), if rx_open => {
                    match line {
                        Some(l) => handle_line(&l, &mut access_denied, &mut last_err, &mut url_emitted),
                        None => rx_open = false,
                    }
                }
                _ = ticker.tick() => {
                    if inst.cancel_login.load(Ordering::SeqCst) {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        for r in readers { r.abort(); }
                        return Ok(LoginOutcome::Cancelled);
                    }
                    let st = cinema_net::tailscale::TailscaleCli::new().status().await;
                    if st.is_ready() {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        for r in readers { r.abort(); }
                        return Ok(LoginOutcome::Connected(st));
                    }
                    if let Ok(Some(exit)) = child.try_wait() {
                        // Drain the remaining output before deciding.
                        let deadline = Instant::now() + Duration::from_millis(400);
                        while rx_open && Instant::now() < deadline {
                            match tokio::time::timeout(Duration::from_millis(80), rx.recv()).await {
                                Ok(Some(l)) => handle_line(&l, &mut access_denied, &mut last_err, &mut url_emitted),
                                Ok(None) => rx_open = false,
                                Err(_) => break,
                            }
                        }
                        let st2 = cinema_net::tailscale::TailscaleCli::new().status().await;
                        if st2.is_ready() {
                            return Ok(LoginOutcome::Connected(st2));
                        }
                        if access_denied && !exit.success() {
                            return Ok(LoginOutcome::AccessDenied);
                        }
                        if exit.success() {
                            return Err("دستور tailscale up پایان یافت ولی اتصال برقرار نشد؛ دوباره تلاش کنید.".into());
                        }
                        let code = exit.code().unwrap_or(-1);
                        return Err(match last_err {
                            Some(m) => format!("ورود به Tailscale ناموفق بود: {m}"),
                            None => format!("tailscale up با کد {code} خارج شد."),
                        });
                    }
                    if started.elapsed() > Duration::from_secs(600) {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        for r in readers { r.abort(); }
                        return Err("زمان ورود به حساب به پایان رسید؛ دوباره تلاش کنید.".into());
                    }
                }
            }
        }
    }

    fn finish_login_error(app: &AppHandle, inst: &Arc<Installer>, msg: String) {
        push(app, inst, |u| {
            u.phase = "error".into();
            u.active = false;
            u.error = Some(msg.clone());
            u.detail = "ورود به حساب Tailscale ناموفق بود.".into();
            u.login_url = None;
        });
        tracing::warn!("tailscale login failed: {}", clean_line(&msg));
    }

    /// Path of the Tailscale CLI used for the interactive `up` (honours `CINEMA_TAILSCALE_BIN`
    /// like `TailscaleCli`, then PATH).
    fn tailscale_binary() -> Option<PathBuf> {
        if let Some(b) = std::env::var("CINEMA_TAILSCALE_BIN").ok().filter(|s| !s.trim().is_empty()) {
            return Some(PathBuf::from(b));
        }
        find_tool("tailscale")
    }

    async fn run_login(app: &AppHandle, inst: &Arc<Installer>) {
        let res: Result<LoginOutcome, String> = async {
            let bin = tailscale_binary().ok_or_else(|| "Tailscale روی سیستم نصب نیست.".to_string())?;
            let mut out = drive_login_child(app, inst, &bin, &["up".to_string()]).await?;
            if matches!(out, LoginOutcome::AccessDenied) {
                // The desktop user lacks operator permission on a pre-existing install: one retry as
                // root through pkexec (fixed binary + fixed argument).
                let pk = find_tool("pkexec").ok_or_else(|| "pkexec پیدا نشد.".to_string())?;
                push(app, inst, |u| {
                    u.detail = "اجرای tailscale up نیاز به تأیید مدیر سیستم دارد — پنجرهٔ احراز هویت را کامل کنید…".into();
                    u.login_url = None;
                });
                out = drive_login_child(app, inst, &pk, &[bin.to_string_lossy().into_owned(), "up".to_string()]).await?;
            }
            Ok(out)
        }
        .await;
        inst.busy.store(false, Ordering::SeqCst);
        inst.cancel_login.store(false, Ordering::SeqCst);
        match res {
            Ok(LoginOutcome::Connected(st)) => {
                if let Some(app_state) = app.try_state::<AppState>() {
                    if let Ok(mut core) = app_state.inner.core.lock() {
                        core.tailscale_status = st.clone();
                        core.dirty = true;
                    }
                }
                let ip = st.self_ip.clone().unwrap_or_default();
                push(app, inst, |u| {
                    u.phase = "connected".into();
                    u.active = false;
                    u.error = None;
                    u.login_url = None;
                    u.detail = format!("Tailscale متصل شد — {ip}");
                });
                tracing::info!("tailscale login: connected");
            }
            Ok(LoginOutcome::Cancelled) => {
                push(app, inst, |u| {
                    if u.phase == "login" {
                        u.phase = "idle".into();
                    }
                    u.active = false;
                    u.login_url = None;
                    u.detail = "ورود به Tailscale لغو شد.".into();
                });
            }
            Ok(LoginOutcome::AccessDenied) => {
                finish_login_error(app, inst, "اجرای tailscale up نیازمند دسترسی مدیر است و از طریق pkexec هم اجازه داده نشد.".into())
            }
            Err(msg) => finish_login_error(app, inst, msg),
        }
    }

    pub(super) async fn start_install(app: AppHandle, inst: Arc<Installer>) -> Result<(), String> {
        if inst.busy.swap(true, Ordering::SeqCst) {
            return Err("عملیات Tailscale از قبل در حال انجام است.".into());
        }
        if let Err(e) = detect_platform() {
            inst.busy.store(false, Ordering::SeqCst);
            push(&app, &inst, |u| {
                u.phase = "error".into();
                u.active = false;
                u.error = Some(e.clone());
                u.detail = "نصب Tailscale ممکن نیست.".into();
            });
            return Err(e);
        }
        let st = cinema_net::tailscale::TailscaleCli::new().status().await;
        if st.installed {
            inst.busy.store(false, Ordering::SeqCst);
            return Err("Tailscale از قبل روی این سیستم نصب است.".into());
        }
        inst.cancel_login.store(false, Ordering::SeqCst);
        push(&app, &inst, |u| {
            *u = TsInstallUi {
                phase: "preparing".into(),
                active: true,
                detail: "بررسی سیستم و ابزارهای موردنیاز…".into(),
                ..Default::default()
            };
        });
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            run_install(&app2, &inst).await;
        });
        Ok(())
    }

    pub(super) async fn start_login(app: AppHandle, inst: Arc<Installer>) -> Result<(), String> {
        if inst.busy.swap(true, Ordering::SeqCst) {
            return Err("عملیات Tailscale از قبل در حال انجام است.".into());
        }
        let st = cinema_net::tailscale::TailscaleCli::new().status().await;
        if st.is_ready() {
            inst.busy.store(false, Ordering::SeqCst);
            return Err("Tailscale از قبل متصل است.".into());
        }
        if !st.installed {
            inst.busy.store(false, Ordering::SeqCst);
            return Err("اول Tailscale را نصب کنید.".into());
        }
        inst.cancel_login.store(false, Ordering::SeqCst);
        push(&app, &inst, |u| {
            u.phase = "login".into();
            u.active = true;
            u.error = None;
            u.login_url = None;
            u.detail = "در حال اجرای tailscale up و دریافت لینک ورود…".into();
        });
        let app2 = app.clone();
        tauri::async_runtime::spawn(async move {
            run_login(&app2, &inst).await;
        });
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use linux::start_install;

#[cfg(target_os = "linux")]
use linux::start_login;

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use super::linux::detect_platform;

    #[test]
    fn os_release_parsing_reads_quoted_values() {
        let m = parse_os_release("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_CODENAME=resolute\n# comment\nEMPTY=\n");
        assert_eq!(m.get("ID").map(String::as_str), Some("ubuntu"));
        assert_eq!(m.get("VERSION_CODENAME").map(String::as_str), Some("resolute"));
        assert_eq!(m.get("NAME").map(String::as_str), Some("Ubuntu"));
        assert_eq!(m.get("EMPTY").map(String::as_str), Some(""));
    }

    #[test]
    fn arch_mapping_targets_debian_names() {
        assert_eq!(deb_arch("x86_64"), Some("amd64"));
        assert_eq!(deb_arch("aarch64"), Some("arm64"));
        assert_eq!(deb_arch("arm"), Some("armhf"));
        assert_eq!(deb_arch("mips"), None);
    }

    #[test]
    fn version_compare_orders_tailscale_versions() {
        use std::cmp::Ordering;
        assert_eq!(cmp_versions("1.106.6", "1.106.6"), Ordering::Equal);
        assert_eq!(cmp_versions("1.106.6", "1.106.10"), Ordering::Less);
        assert_eq!(cmp_versions("1.106.10", "1.106.6"), Ordering::Greater);
        assert_eq!(cmp_versions("1.106.6", "1.106.6-1"), Ordering::Less);
        assert_eq!(cmp_versions("1.9.0", "1.10.0"), Ordering::Less);
        assert_eq!(cmp_versions("1.106.6", "1.102.4"), Ordering::Greater);
    }

    #[test]
    fn packages_index_picks_newest_tailscale() {
        let idx = "Package: tailscale\nVersion: 1.102.4\nFilename: pool/tailscale_1.102.4_amd64.deb\nSHA256: AAAA\nSize: 10\n\n\
Package: curl\nVersion: 8.0\nFilename: pool/curl.deb\nSHA256: BBBB\nSize: 5\n\n\
Package: tailscale\nVersion: 1.106.6\nFilename: pool/tailscale_1.106.6_amd64.deb\nSHA256: cccc1111\nSize: 41166064\n\n\
Package: tailscale\nVersion: 1.96.2\nFilename: pool/tailscale_1.96.2_amd64.deb\nSHA256: DDDD\nSize: 7\n";
        let e = pick_tailscale(idx).expect("tailscale entry");
        assert_eq!(e.version, "1.106.6");
        assert_eq!(e.filename, "pool/tailscale_1.106.6_amd64.deb");
        assert_eq!(e.sha256, "cccc1111");
        assert_eq!(e.size, 41166064);
        assert!(pick_tailscale("Package: other\nVersion: 1\n").is_none());
    }

    #[test]
    fn inrelease_sha256_lookup_finds_index_entry() {
        let text = "Origin: Tailscale\nCodename: resolute\nMD5Sum:\n 00112233445566778899aabbccddeeff 10 main/binary-amd64/Packages.gz\nSHA256:\n abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789 14166 main/binary-amd64/Packages.gz\n ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff 12 main/binary-arm64/Packages.gz\nSHA512:\n nothex 1 main/binary-amd64/Packages.gz\n";
        let (sha, size) = inrelease_sha256(text, "main/binary-amd64/Packages.gz").expect("entry");
        assert_eq!(sha, "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789");
        assert_eq!(size, 14166);
        assert!(inrelease_sha256(text, "main/binary/riscv64/Packages.gz").is_none());
    }

    #[test]
    fn url_and_username_validators() {
        assert!(is_valid_base_url("https://pkgs.tailscale.com/stable/ubuntu"));
        assert!(is_valid_base_url("https://mirrors.ustc.edu.cn/tailscale/ubuntu"));
        assert!(is_valid_base_url("http://127.0.0.1:8080/ubuntu"));
        assert!(!is_valid_base_url("http://mirrors.example.com/ubuntu"));
        assert!(!is_valid_base_url("https://bad host/ubuntu"));
        assert!(!is_valid_base_url("https://x/ubuntu;rm -rf /"));

        let plat = detect_platform();
        if let Ok(p) = plat {
            assert!(valid_username(&p.user));
        }
        assert!(valid_username("kavi"));
        assert!(!valid_username("-rf"));
        assert!(!valid_username("a b"));
        assert!(!valid_username(""));
    }

    #[test]
    fn login_url_validation_and_extraction() {
        assert!(is_login_url("https://login.tailscale.com/a/gd38566aa0a83ed26"));
        assert!(!is_login_url("https://login.tailscale.com/a/abc def"));
        assert!(!is_login_url("https://evil.example/a/abc"));
        assert!(!is_login_url("http://login.tailscale.com/a/abc"));
        let line = "\tTo authenticate, visit: https://login.tailscale.com/a/g9b9d123ab0086953";
        assert_eq!(extract_login_url(line).as_deref(), Some("https://login.tailscale.com/a/g9b9d123ab0086953"));
        assert_eq!(extract_login_url("Log in at: https://login.tailscale.com/a/abcdef123"), Some("https://login.tailscale.com/a/abcdef123".into()));
        assert!(extract_login_url("nothing here").is_none());
    }

    #[test]
    fn clean_line_strips_ansi_and_control_chars() {
        assert_eq!(clean_line("\u{1b}[32m  INFO\u{1b}[0m  hello\r"), "INFO  hello");
        assert_eq!(clean_line("a\tb"), "a\tb");
        assert!(clean_line(&"x".repeat(400)).ends_with('…'));
    }

    #[test]
    fn install_line_progress_mapping() {
        let (p, d, _) = linux::classify_install_line("Preparing to unpack .../tailscale.deb ...", 0.0);
        assert_eq!(p, 8.0);
        assert!(d.is_some());
        let (p, _, _) = linux::classify_install_line("Unpacking tailscale (1.106.6) ...", 5.0);
        assert_eq!(p, 35.0);
        let (p, _, _) = linux::classify_install_line("Setting up tailscale (1.106.6) ...", 35.0);
        assert_eq!(p, 78.0);
        let (p, _, ph) = linux::classify_install_line("TS_STAGE configuring", 78.0);
        assert_eq!(p, 95.0);
        assert_eq!(ph, Some("configuring"));
        // never moves backwards
        let (p, _, _) = linux::classify_install_line("Unpacking something (trigger) ...", 80.0);
        assert_eq!(p, 80.0);
    }
}

//! Host-side runtime: embedded server lifecycle, token approval, authority effects → network
//! and local player, host readiness for barriers, periodic authority tick.

use std::net::IpAddr;
use std::sync::Arc;

use cinema_core::protocol::*;
use cinema_core::session::{
    validate_host_transfer_accept, AuthorityConfig, AuthorityNotice, DenyReason, Effect, NetworkQuality, SessionAuthority,
    HOST_TRANSFER_MIGRATION_WINDOW_MS, HOST_TRANSFER_PROPOSE_TIMEOUT_MS,
};
use cinema_core::statemachine::{PlayerPhase, SessionPhase};
use cinema_core::state::{CommandAction, PlaybackPhase};
use cinema_core::media::MediaDescriptor;
use cinema_core::sync::{FollowerOutput, TargetSource};
use cinema_core::ids::generate_session_id;
use cinema_media::PlayerStatus;
use cinema_net::server::CredentialStatus;
use cinema_net::tailscale::TailscaleStatus;
use cinema_net::{start_server, ServerConfig, ServerEvent, TokenCheck};
use cinema_store::SessionRecord;

use crate::runtime::{apply_player_commands, reason_text, set_session_phase};
use crate::state::*;
use crate::types::*;

pub const INVITE_TTL_MS: f64 = 2.0 * 3600.0 * 1000.0;

enum BindPlan {
    Tailscale { ip: IpAddr, hosts: Vec<String> },
    Lan { ip: IpAddr, hosts: Vec<String> },
    Loopback,
}

impl BindPlan {
    fn ip(&self) -> IpAddr {
        match self {
            BindPlan::Tailscale { ip, .. } | BindPlan::Lan { ip, .. } => *ip,
            BindPlan::Loopback => IpAddr::from([127, 0, 0, 1]),
        }
    }
    fn kind(&self) -> NetKind {
        match self {
            BindPlan::Tailscale { .. } => NetKind::Tailscale,
            BindPlan::Lan { .. } => NetKind::Lan,
            BindPlan::Loopback => NetKind::Loopback,
        }
    }
    fn hosts(&self) -> Vec<String> {
        match self {
            BindPlan::Tailscale { ip, hosts } | BindPlan::Lan { ip, hosts } => {
                let mut v = hosts.clone();
                v.push(ip.to_string());
                let mut out: Vec<String> = Vec::new();
                for h in v {
                    if !out.contains(&h) {
                        out.push(h);
                    }
                }
                out
            }
            BindPlan::Loopback => vec!["127.0.0.1".into()],
        }
    }
}

fn choose_bind(requested: &str, ts: &TailscaleStatus, interfaces: &[cinema_net::LocalInterface]) -> Result<BindPlan, String> {
    let ts_ip: Option<IpAddr> = if ts.is_ready() {
        ts.self_ip.as_ref().and_then(|s| s.parse::<IpAddr>().ok()).filter(|ip| cinema_net::lan::is_tailscale_ip(*ip) || ip.is_loopback())
    } else {
        None
    };
    let lan = cinema_net::lan_interfaces();
    let mut ts_hosts: Vec<String> = Vec::new();
    if let Some(dns) = &ts.self_dns_name {
        if !dns.is_empty() && dns.len() <= 253 {
            ts_hosts.push(dns.clone());
        }
    }
    for i in interfaces.iter().filter(|i| i.is_tailscale && !i.ip.is_loopback()) {
        if matches!(i.ip, IpAddr::V4(_)) {
            let s = i.ip.to_string();
            if !ts_hosts.contains(&s) {
                ts_hosts.push(s);
            }
        }
    }
    let req = requested.trim().to_ascii_lowercase();
    match req.as_str() {
        "" | "auto" => {
            if let Some(ip) = ts_ip {
                Ok(BindPlan::Tailscale { ip, hosts: ts_hosts })
            } else if let Some(i) = lan.first() {
                Ok(BindPlan::Lan { ip: i.ip, hosts: Vec::new() })
            } else {
                Ok(BindPlan::Loopback)
            }
        }
        "tailscale" => {
            let ip = ts_ip.ok_or_else(|| "Tailscale متصل نیست. ابتدا Tailscale را روشن کرده و وارد حساب شوید، یا اتصال از طریق شبکهٔ محلی (LAN) را انتخاب کنید.".to_string())?;
            Ok(BindPlan::Tailscale { ip, hosts: ts_hosts })
        }
        "lan" => {
            let i = lan.first().ok_or_else(|| "هیچ نشانی شبکهٔ محلی خصوصی (192.168.x / 10.x / 172.16-31.x) پیدا نشد.".to_string())?;
            Ok(BindPlan::Lan { ip: i.ip, hosts: Vec::new() })
        }
        "loopback" => Ok(BindPlan::Loopback),
        other => {
            let ip: IpAddr = other.parse().map_err(|_| "نشانی Bind نامعتبر است. یکی از گزینه‌های خودکار، Tailscale، LAN یا یک IP خصوصی مجاز را انتخاب کنید.".to_string())?;
            if !cinema_net::is_allowed_bind_ip(ip) {
                return Err("سرور فقط می‌تواند روی نشانی Tailscale، شبکهٔ محلی خصوصی یا Loopback Bind شود؛ آدرس‌های عمومی و 0.0.0.0 مجاز نیستند.".into());
            }
            if ip.is_loopback() {
                Ok(BindPlan::Loopback)
            } else if cinema_net::lan::is_tailscale_ip(ip) {
                Ok(BindPlan::Tailscale { ip, hosts: ts_hosts })
            } else if cinema_net::lan::is_private_lan_ip(ip) {
                if !interfaces.iter().any(|i| i.ip == ip) && !lan.iter().any(|i| i.ip == ip) {
                    return Err("این نشانی روی هیچ رابط شبکه‌ای این دستگاه وجود ندارد.".into());
                }
                Ok(BindPlan::Lan { ip, hosts: Vec::new() })
            } else {
                Err("آدرس Bind مجاز نیست.".into())
            }
        }
    }
}

/// Start an embedded host session. Picks a concrete bind address (never wildcard).
pub async fn start_host_async(inner: Arc<Inner>, opts: HostStartOptions) -> Result<(), String> {
    {
        let core = inner.core.lock().unwrap();
        if core.host.is_some() || core.guest.is_some() {
            return Err("یک نشست فعال است؛ ابتدا آن را ببندید.".into());
        }
    }
    let ts = cinema_net::TailscaleCli::new().status().await;
    let interfaces = cinema_net::list_interfaces();
    let plan = choose_bind(opts.bind_ip.as_deref().unwrap_or("auto"), &ts, &interfaces)?;

    let (device_id, device_name, port, control_mode, buffering_policy, auto_approve, countdown_ms, lead) = {
        let core = inner.core.lock().unwrap();
        (
            core.device_id.clone(),
            core.device_name.clone(),
            opts.port.unwrap_or(core.prefs.port).clamp(1024, 65535),
            opts.control_mode.unwrap_or(core.prefs.control_mode),
            opts.buffering_policy.unwrap_or(core.prefs.buffering_policy),
            opts.auto_approve.unwrap_or(core.prefs.auto_approve_guests),
            core.prefs.network_countdown_ms,
            core.prefs.lead_config(),
        )
    };

    let session_id = generate_session_id();
    let epoch: u64 = 1;
    let clock_for_server = inner.clock.clone();
    let host_time: cinema_net::server::HostTimeFn = Arc::new(move || clock_for_server.lock().unwrap().stable_wall_ms());
    let cfg = ServerConfig {
        auth_timeout_ms: 180_000,
        ..ServerConfig::new(plan.ip(), port, session_id.clone(), host_time)
    };
    let mut handle = start_server(cfg).await.map_err(|e| format!("راه‌اندازی سرور ممکن نشد: {e}"))?;
    let local_addr = handle.local_addr;
    let ctl = handle.ctl.clone();
    let tokens = handle.ctl.tokens.clone();

    // The state may have changed while we were awaiting the bind.
    let busy = {
        let core = inner.core.lock().unwrap();
        core.host.is_some() || core.guest.is_some()
    };
    if busy {
        handle.stop().await;
        return Err("یک نشست فعال است؛ ابتدا آن را ببندید.".into());
    }

    let generation = inner.net_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let tx = inner.central_tx.clone();
    let stop_ctl = ctl.clone();
    tauri::async_runtime::spawn(async move {
        // Forward server events until the server task has fully shut down (channel closed).
        while let Some(event) = handle.events.recv().await {
            if tx.send(RuntimeEvent::Server { generation, event }).is_err() {
                break;
            }
        }
    });

    let mut core = inner.core.lock().unwrap();
    core.tailscale_status = ts;
    core.interfaces = interfaces;
    core.reset_for_solo();
    let walls = inner.wall_ms();
    let stable = inner.host_stable_ms();

    let mut authority = SessionAuthority::new(
        session_id.clone(),
        epoch,
        device_id.clone(),
        device_name.clone(),
        control_mode,
        buffering_policy,
        AuthorityConfig { lead, network_countdown_ms: countdown_ms, ..AuthorityConfig::default() },
    );

    // Seed the session timeline from the currently loaded media (paused at the current position).
    let (seed, current_pos) = {
        let loaded = core.loaded.as_ref().filter(|l| l.started && !l.is_live).map(|l| l.descriptor.clone());
        let pos = inner.with_engine(|e| e.status().position_ms).unwrap_or(0.0);
        (loaded, pos)
    };
    let mut effects = Vec::new();
    let mut session_media_rev = None;
    if let Some(desc) = seed {
        effects.extend(authority.set_media(desc, stable));
        effects.extend(authority.set_initial_position(current_pos.max(0.0), stable));
        session_media_rev = Some(authority.media_revision());
    }
    inner.with_engine(|e| {
        let _ = e.pause();
    });

    let hosts = plan.hosts();
    let mut host_rt = HostRuntime {
        generation,
        shutdown: None,
        auto_approve,
        session_id: session_id.clone(),
        epoch,
        authority,
        ctl,
        net_kind: plan.kind(),
        bind_ip: plan.ip().to_string(),
        addresses: hosts,
        invite: None,
        pending_guests: Vec::new(),
        pending_tokens: std::collections::HashMap::new(),
        control_requests: Vec::new(),
        started_at_ms: walls,
        host_ready_for: None,
        host_declined_for: None,
        last_quality_update_ms: 0.0,
        last_invite_reissue_ms: walls,
        degraded_notified: false,
        owd_ewma_ms: 0.0,
        owd_jitter_ms: 0.0,
        last_owd_ms: None,
        quality_sent: NetworkQuality::default(),
        transfer: None,
        migration: None,
    };
    let token = tokens.issue_invite("مهمان", walls, INVITE_TTL_MS);
    host_rt.invite = Some(InviteState { token, expires_at_ms: walls + INVITE_TTL_MS });
    let _ = (&local_addr, &stop_ctl);
    core.host = Some(host_rt);
    core.mode = Mode::Host;
    set_session_phase(&mut core, SessionPhase::Synchronized);
    if let (Some(l), Some(rev)) = (core.loaded.as_mut(), session_media_rev) {
        l.session_revision = Some(rev);
    }
    // Follower adopts the initial snapshot immediately so the host local player is reconciled.
    let (sid, ep) = { let h = core.host.as_ref().unwrap(); (h.session_id.clone(), h.epoch) };
    let _ = (sid, ep);
    process_host_effects(&inner, &mut core, effects, stable);
    core.session_started_at_ms = Some(walls);
    core.session_summary_notes.clear();
    if let Some(h) = core.host.as_ref() {
        let record = SessionRecord {
            id: None,
            session_id: h.session_id.clone(),
            role: "host".into(),
            peer_name: None,
            media_title: core.loaded.as_ref().map(|l| l.title()),
            started_at_ms: walls,
            ended_at_ms: None,
            mode: "host".into(),
            summary: None,
        };
        let _ = inner.store.record_session(&record);
    }
    let net_label = match core.host.as_ref().unwrap().net_kind {
        NetKind::Tailscale => "Tailscale",
        NetKind::Lan => "شبکهٔ محلی",
        NetKind::Loopback => "Loopback (آزمایشی)",
    };
    inner.notice("success", "host_started", format!("نشست میزبانی روی {net_label} ({}) آغاز شد.", core.host.as_ref().unwrap().bind_ip));
    core.dirty = true;
    Ok(())
}

/// End the host session gracefully and return to Solo.
pub fn stop_host(inner: &Arc<Inner>, core: &mut CoreState, reason: &str) {
    let stable = inner.host_stable_ms();
    if let Some(act) = core.pending_activation.take() {
        act.ctl.shutdown_quiet();
    }
    let effects = core.host.as_mut().map(|h| h.authority.end_session(reason, stable));
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    let info = core.host.as_ref().map(|h| (h.session_id.clone(), h.ctl.tokens.clone(), h.ctl.clone()));
    if let Some((sid, tokens, _ctl)) = info {
        tokens.revoke_all_guests();
        inner.store.finish_session(&sid, inner.wall_ms(), Some(reason));
    }
    if let Some(h) = core.host.take() {
        // Closes every guest connection and stops the listener; the server task then exits.
        h.ctl.shutdown();
    }
    inner.with_engine(|e| {
        let _ = e.pause();
    });
    core.reset_for_solo();
    core.dirty = true;
}

pub fn invite_ui(core: &CoreState, h: &HostRuntime, wall: f64) -> Option<InviteUi> {
    let inv = h.invite.as_ref()?;
    if inv.expires_at_ms <= wall {
        return None;
    }
    let _ = core;
    let primary = h.addresses.first().cloned().unwrap_or_else(|| h.bind_ip.clone());
    let port = h.ctl.local_addr.port();
    let code = make_invite_code(&h.session_id, &primary, port, &inv.token);
    let text = format_invite_text(&h.session_id, &primary, port, &inv.token);
    Some(InviteUi {
        session_id: h.session_id.clone(),
        host: primary,
        port,
        token: inv.token.clone(),
        expires_at_ms: inv.expires_at_ms,
        code,
        text,
        addresses: h.addresses.clone(),
    })
}

/// Issue a fresh invite token (revoking earlier unused invites).
pub fn new_invite(inner: &Arc<Inner>, core: &mut CoreState) -> Result<InviteUi, String> {
    let wall = inner.wall_ms();
    let Some(h) = core.host.as_mut() else { return Err("نشست میزبانی فعال نیست.".into()) };
    h.ctl.tokens.revoke_pending_invites();
    let token = h.ctl.tokens.issue_invite("مهمان", wall, INVITE_TTL_MS);
    h.invite = Some(InviteState { token, expires_at_ms: wall + INVITE_TTL_MS });
    h.last_invite_reissue_ms = wall;
    core.dirty = true;
    invite_ui(core, core.host.as_ref().unwrap(), wall).ok_or_else(|| "ساخت دعوت‌نامه ناموفق بود".into())
}

pub fn revoke_invites(inner: &Arc<Inner>, core: &mut CoreState) {
    if let Some(h) = core.host.as_mut() {
        let n = h.ctl.tokens.revoke_pending_invites();
        h.invite = None;
        inner.notice("info", "invites_revoked", format!("{n} دعوت‌نامهٔ استفاده‌نشده باطل شد."));
    }
    core.dirty = true;
}

fn maybe_reissue_invite(inner: &Arc<Inner>, core: &mut CoreState, wall: f64) {
    let need = match core.host.as_ref() {
        Some(h) => match &h.invite {
            None => wall - h.last_invite_reissue_ms > 60_000.0,
            Some(inv) => inv.expires_at_ms - wall < 600_000.0 && wall - h.last_invite_reissue_ms > 300_000.0,
        },
        None => false,
    };
    if need {
        if let Ok(_) = new_invite(inner, core) {
            tracing::info!("invite token rotated");
        }
    }
}

fn reject_join(inner: &Arc<Inner>, core: &mut CoreState, conn_id: u64, device_id: &str, code: &str) {
    let stable = inner.host_stable_ms();
    let wall = inner.wall_ms();
    if let Some(h) = core.host.as_mut() {
        h.pending_guests.retain(|g| g.conn_id != conn_id);
        h.pending_tokens.remove(&conn_id);
    }
    let result = core.host.as_ref().map(|h| h.authority.auth_result(false, false, Some(code.to_string()), None, stable));
    if let (Some(h), Some(result)) = (core.host.as_ref(), result) {
        h.ctl.resolve_join(conn_id, false, result, device_id);
    }
    let _ = (inner, wall);
    core.dirty = true;
}

fn accept_guest(inner: &Arc<Inner>, core: &mut CoreState, conn_id: u64, device_id: &str, device_name: &str, stable: f64) {
    if core.host.is_none() {
        return;
    }
    if let Some(h) = core.host.as_mut() {
        h.pending_guests.retain(|g| g.device_id != device_id);
    }
    let reconnected = core.host.as_ref().map(|h| h.authority.guest(device_id).is_some()).unwrap_or(false);
    let effects = core.host.as_mut().map(|h| h.authority.guest_joined(device_id, device_name, reconnected, stable));
    let result = core.host.as_ref().map(|h| h.authority.auth_result(true, false, None, Some(Role::Guest), stable));
    // Send AUTH_RESULT first (the connection becomes authenticated), then the queued effects
    // (MEDIA_INFO, STATE_SNAPSHOT, SESSION_INFO) — ordering is preserved by the conn channel.
    if let (Some(h), Some(result)) = (core.host.as_ref(), result) {
        h.ctl.resolve_join(conn_id, true, result, device_id);
    }
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    core.dirty = true;
}

/// Host UI decision for a pending guest.
pub fn resolve_pending(inner: &Arc<Inner>, core: &mut CoreState, conn_id: u64, accept: bool) {
    let stable = inner.host_stable_ms();
    let Some(h) = core.host.as_ref() else { return };
    let Some(pg) = h.pending_guests.iter().find(|g| g.conn_id == conn_id).cloned() else { return };
    let token = h.pending_tokens.get(&conn_id).cloned().unwrap_or_default();
    let tokens = h.ctl.tokens.clone();
    if let Some(h) = core.host.as_mut() {
        h.pending_guests.retain(|g| g.conn_id != conn_id);
        h.pending_tokens.remove(&conn_id);
    }
    if accept {
        if !token.is_empty() {
            tokens.approve(&token);
        }
        accept_guest(inner, core, conn_id, &pg.device_id, &pg.device_name, stable);
        inner.notice("info", "guest_approved", format!("ورود «{}» تأیید شد.", pg.device_name));
    } else {
        if !token.is_empty() {
            tokens.revoke(&token);
        }
        reject_join(inner, core, conn_id, &pg.device_id, "declined");
        inner.notice("info", "guest_declined", format!("ورود «{}» رد شد.", pg.device_name));
    }
    core.dirty = true;
}

pub fn kick_device(inner: &Arc<Inner>, core: &mut CoreState, device_id: &str) {
    let stable = inner.host_stable_ms();
    let Some(h) = core.host.as_ref() else { return };
    let conn = h.ctl.conn_for_device(device_id);
    h.ctl.tokens.revoke_device(device_id);
    if let Some(h) = core.host.as_mut() {
        h.pending_guests.retain(|g| g.device_id != device_id);
        h.control_requests.retain(|c| c.device_id != device_id);
    }
    let effects = core.host.as_mut().map(|h| h.authority.kick_guest(device_id, "kicked", stable));
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    if let (Some(conn), Some(h)) = (conn, core.host.as_ref()) {
        h.ctl.close_conn(conn, None);
    }
    inner.notice("info", "guest_kicked", "مهمان از نشست حذف و دسترسی‌اش باطل شد.");
    core.dirty = true;
}

pub fn set_control_mode(inner: &Arc<Inner>, core: &mut CoreState, mode: ControlMode) {
    let stable = inner.host_stable_ms();
    let effects = core.host.as_mut().map(|h| {
        if mode != ControlMode::RequestControl {
            h.control_requests.clear();
        }
        h.authority.set_control_mode(mode, stable)
    });
    if core.mode == Mode::Host {
        core.prefs.control_mode = mode;
        let _ = inner.store.set_setting("prefs", &serde_json::to_value(&core.prefs).unwrap_or_default());
    }
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    core.dirty = true;
}

pub fn set_buffering_policy(inner: &Arc<Inner>, core: &mut CoreState, policy: BufferingPolicy) {
    let stable = inner.host_stable_ms();
    let effects = core.host.as_mut().map(|h| h.authority.set_buffering_policy(policy, stable));
    if core.mode == Mode::Host {
        core.prefs.buffering_policy = policy;
        let _ = inner.store.set_setting("prefs", &serde_json::to_value(&core.prefs).unwrap_or_default());
    }
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    core.dirty = true;
}

pub fn grant_control(inner: &Arc<Inner>, core: &mut CoreState, device_id: &str, grant: bool) {
    let stable = inner.host_stable_ms();
    let effects = core.host.as_mut().map(|h| h.authority.grant_control(device_id, grant, stable));
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    core.dirty = true;
}

pub fn confirm_match(inner: &Arc<Inner>, core: &mut CoreState, device_id: &str, offset_ms: f64) {
    let stable = inner.host_stable_ms();
    let offset = offset_ms.clamp(-600_000.0, 600_000.0);
    let effects = core.host.as_mut().map(|h| h.authority.host_confirm_match(device_id, offset));
    if let Some(effects) = effects {
        process_host_effects(inner, core, effects, stable);
    }
    core.dirty = true;
}


/// Shared JOIN path: migration token (participants of a host transfer), pending approval,
/// approved reconnects, and the typed rejection codes.
fn process_join_request(inner: &Arc<Inner>, core: &mut CoreState, j: BufferedJoin, stable: f64) {
    // Participants migrating from the previous host present the migration token. During the
    // migration window only the expected device ids are admitted through it (one-time hand-off);
    // after the window the token is an ordinary approved token (see `tick_transfer`).
    let migrating = core.host.as_ref().and_then(|h| h.migration.as_ref()).map(|m| m.token == j.token && m.expected.iter().any(|d| d == &j.device_id)).unwrap_or(false);
    if migrating {
        accept_migrated_guest(inner, core, j.conn_id, &j.device_id, &j.device_name, stable);
        return;
    }
    let (sid, auto, check) = {
        let h = core.host.as_ref().unwrap();
        (h.session_id.clone(), h.auto_approve, h.ctl.tokens.check(&j.token, inner.wall_ms()))
    };
    if j.session_id != sid {
        reject_join(inner, core, j.conn_id, &j.device_id, "session_not_found");
        return;
    }
    match check {
        TokenCheck::Valid { status: CredentialStatus::PendingApproval, .. } => {
            if auto {
                core.host.as_ref().unwrap().ctl.tokens.approve(&j.token);
                accept_guest(inner, core, j.conn_id, &j.device_id, &j.device_name, stable);
                inner.notice("info", "guest_auto_approved", format!("«{}» به‌صورت خودکار پذیرفته شد.", j.device_name));
            } else {
                {
                    let Some(h) = core.host.as_mut() else { return };
                    h.pending_guests.retain(|g| g.device_id != j.device_id);
                    h.pending_guests.push(PendingGuestUi { conn_id: j.conn_id, device_id: j.device_id.clone(), device_name: j.device_name.clone(), requested_at_ms: inner.wall_ms() });
                    h.pending_tokens.retain(|c, _| *c != j.conn_id);
                    h.pending_tokens.insert(j.conn_id, j.token.clone());
                }
                let result = core.host.as_ref().map(|h| h.authority.auth_result(false, true, Some("pending_approval".into()), None, stable));
                if let (Some(h), Some(result)) = (core.host.as_ref(), result) {
                    h.ctl.resolve_join(j.conn_id, false, result, &j.device_id);
                }
                inner.notice("info", "guest_request", format!("درخواست ورود از «{}» — در پنل هم‌تماشا تأیید یا رد کنید.", j.device_name));
                core.dirty = true;
            }
        }
        TokenCheck::Valid { status: CredentialStatus::Approved, device_id: bound } => {
            if bound.as_deref().map(|b| b != j.device_id).unwrap_or(false) {
                reject_join(inner, core, j.conn_id, &j.device_id, "device_mismatch");
                return;
            }
            let _ = j.reconnect;
            accept_guest(inner, core, j.conn_id, &j.device_id, &j.device_name, stable);
        }
        TokenCheck::Valid { status: CredentialStatus::Revoked, .. } | TokenCheck::Revoked => reject_join(inner, core, j.conn_id, &j.device_id, "token_revoked"),
        TokenCheck::Unknown => reject_join(inner, core, j.conn_id, &j.device_id, "invalid_token"),
        TokenCheck::Expired => reject_join(inner, core, j.conn_id, &j.device_id, "token_expired"),
        TokenCheck::DeviceMismatch => reject_join(inner, core, j.conn_id, &j.device_id, "device_mismatch"),
    }
}

fn accept_migrated_guest(inner: &Arc<Inner>, core: &mut CoreState, conn_id: u64, device_id: &str, device_name: &str, stable: f64) {
    let out = core.host.as_mut().map(|h| {
        if let Some(m) = h.migration.as_mut() {
            if !m.joined.iter().any(|d| d == device_id) {
                m.joined.push(device_id.to_string());
            }
        }
        let effects = h.authority.guest_joined(device_id, device_name, true, stable);
        let result = h.authority.auth_result(true, false, None, Some(Role::Guest), stable);
        let ok = h.ctl.resolve_join(conn_id, true, result, device_id);
        (effects, ok)
    });
    if let Some((effects, ok)) = out {
        tracing::debug!("migrated guest accepted ({ok})");
        process_host_effects(inner, core, effects, stable);
        inner.notice("info", "guest_migrated", format!("«{device_name}» به میزبان جدید پیوست."));
        core.dirty = true;
    }
}

// ---------------------------------------------------------------------------------------------
// Network events from the embedded server
// ---------------------------------------------------------------------------------------------

pub fn handle_server_event(inner: &Arc<Inner>, core: &mut CoreState, event: ServerEvent) {
    let stable = inner.host_stable_ms();
    if core.host.is_none() {
        return;
    }
    match event {
        ServerEvent::Connected { .. } => {}
        ServerEvent::JoinRequest { conn_id, session_id, token, device_id, device_name, reconnect } => {
            process_join_request(inner, core, BufferedJoin { conn_id, session_id, token, device_id, device_name, reconnect }, stable);
        }
        ServerEvent::Message { conn_id: _, device_id, envelope } => {
            let payload = envelope.payload;
            match payload {
                Message::Telemetry(t) => {
                    // One-way delay estimate from the guest's own clock-converted send time.
                    let owd = (stable - t.sent_at_host_ms).clamp(0.0, 10_000.0);
                    if let Some(h) = core.host.as_mut() {
                        match h.last_owd_ms {
                            None => {
                                h.owd_ewma_ms = owd;
                                h.owd_jitter_ms = 0.0;
                            }
                            Some(prev) => {
                                let dev = (owd - prev).abs();
                                h.owd_jitter_ms += (dev - h.owd_jitter_ms) / 8.0;
                                h.owd_ewma_ms += (owd - h.owd_ewma_ms) / 8.0;
                            }
                        }
                        h.last_owd_ms = Some(owd);
                    }
                    let effects = core.host.as_mut().map(|h| h.authority.handle_telemetry(&device_id, t, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::Heartbeat(_) => {
                    if let Some(h) = core.host.as_mut() {
                        h.authority.handle_heartbeat(&device_id, stable);
                    }
                }
                Message::Ready(r) => {
                    let effects = core.host.as_mut().map(|h| h.authority.handle_ready(&device_id, r, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::NotReady(nr) => {
                    let effects = core.host.as_mut().map(|h| h.authority.handle_not_ready(&device_id, nr, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::BufferingStarted(b) => {
                    let effects = core.host.as_mut().map(|h| h.authority.handle_buffering_started(&device_id, b, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::BufferingEnded(b) => {
                    let effects = core.host.as_mut().map(|h| h.authority.handle_buffering_ended(&device_id, b, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::UserIntent(m) => {
                    // While an authority hand-off is in flight the authority is frozen: nobody,
                    // including the host, may change the timeline until it commits or aborts.
                    if core.host.as_ref().map(|h| h.transfer.is_some()).unwrap_or(false) {
                        if let Some(h) = core.host.as_ref() {
                            let env = Envelope::new(Message::Error(ProtocolError { code: "transfer_in_progress".into(), message: "host transfer is in progress".into(), fatal: false }))
                                .with_session(&h.session_id, h.epoch);
                            h.ctl.send_to_device(&device_id, env);
                        }
                        return;
                    }
                    let effects = core.host.as_mut().map(|h| h.authority.handle_intent(&device_id, m.intent, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::ResyncRequest(r) => {
                    let effects = core.host.as_mut().map(|h| h.authority.handle_resync_request(&device_id, r, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::Leave(l) => {
                    if let Some(h) = core.host.as_ref() {
                        let conn = h.ctl.conn_for_device(&device_id);
                        if let Some(c) = conn {
                            h.ctl.close_conn(c, None);
                        }
                    }
                    let effects = core.host.as_mut().map(|h| h.authority.handle_leave(&device_id, l.reason, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::Reaction(r) => {
                    let kind: String = r.kind.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
                    let effects = core.host.as_mut().map(|h| h.authority.handle_intent(&device_id, UserIntent::Reaction { kind }, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::Chat(c) => {
                    // Identity is authoritative on the host: only the text is taken from the wire.
                    let effects = core.host.as_mut().map(|h| h.authority.handle_intent(&device_id, UserIntent::Chat { text: c.text }, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::MediaInfo(m) => {
                    // Guests may only report their *own* local media for the current revision.
                    let (rev, matches_host) = core.host.as_ref().map(|h| (h.authority.media_revision(), h.authority.media().is_some())).unwrap_or((0, false));
                    if m.from_host || !matches_host || m.revision != rev {
                        return;
                    }
                    let effects = core.host.as_mut().map(|h| h.authority.handle_guest_media(&device_id, m, stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                Message::HostTransfer(msg) => handle_guest_transfer_message(inner, core, &device_id, msg, stable),
                // Guests can never send authoritative or server-only messages.
                _ => {}
            }
        }
        ServerEvent::Disconnected { conn_id, device_id, reason } => {
            if let Some(h) = core.host.as_mut() {
                h.pending_guests.retain(|g| g.conn_id != conn_id);
                h.pending_tokens.remove(&conn_id);
            }
            if let Some(dev) = device_id {
                let connected_before = core.host.as_ref().map(|h| h.authority.guest(&dev).map(|g| g.info.connected).unwrap_or(false)).unwrap_or(false);
                if connected_before {
                    let effects = core.host.as_mut().map(|h| h.authority.guest_left(&dev, Some(reason.clone()), stable));
                    if let Some(effects) = effects {
                        process_host_effects(inner, core, effects, stable);
                    }
                }
                if let Some(h) = core.host.as_mut() {
                    h.control_requests.retain(|c| c.device_id != dev);
                }
            }
            core.dirty = true;
        }
        ServerEvent::Rejected { conn_id, .. } => {
            if let Some(h) = core.host.as_mut() {
                h.pending_guests.retain(|g| g.conn_id != conn_id);
                h.pending_tokens.remove(&conn_id);
            }
            core.dirty = true;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Authority effects
// ---------------------------------------------------------------------------------------------

pub fn process_host_effects(inner: &Arc<Inner>, core: &mut CoreState, effects: Vec<Effect>, stable: f64) {
    for effect in effects {
        match effect {
            Effect::Send { to, message } => {
                let Some(h) = core.host.as_ref() else { return };
                let env = Envelope::new(message.clone()).with_session(&h.session_id, h.epoch);
                match &to {
                    Some(dev) => {
                        h.ctl.send_to_device(dev, env);
                    }
                    None => {
                        h.ctl.broadcast(&env);
                    }
                }
                if let Message::Cancel(_) = &message {
                    core.follower.cancel_all();
                    if let Some(h) = core.host.as_mut() {
                        h.host_ready_for = None;
                        h.host_declined_for = None;
                    }
                }
            }
            Effect::Local(notice) => handle_host_notice(inner, core, notice, stable),
        }
    }
}

fn guest_name(core: &CoreState, device_id: &str) -> String {
    if device_id == core.device_id {
        return core.device_name.clone();
    }
    core.host
        .as_ref()
        .and_then(|h| h.authority.guest(device_id).map(|g| g.info.name.clone()))
        .unwrap_or_else(|| "مهمان".into())
}

fn deny_text(reason: &DenyReason) -> &'static str {
    match reason {
        DenyReason::NotPermitted => "در حالت «فقط میزبان»، مهمان اجازهٔ کنترل پخش را ندارد.",
        DenyReason::ViewOnly => "در حالت «فقط تماشا»، مهمان فقط می‌تواند تماشا کند.",
        DenyReason::ControlNotGranted => "کنترل مهمان فعال نیست؛ میزبان باید اجازه دهد.",
        DenyReason::UnknownDevice => "دستگاه ناشناس است.",
        DenyReason::NoMedia => "هنوز فیلمی در نشست بارگذاری نشده است.",
        DenyReason::PartnerMediaNotReady => "فیلم دستگاه مقابل هنوز با فیلم نشست تطبیق داده نشده است.",
        DenyReason::MediaIncompatible => "فیلم دستگاه مقابل با فیلم نشست سازگار نیست.",
        DenyReason::SessionEnded => "نشست پایان یافته است.",
        DenyReason::RateOutOfRange => "سرعت پخش خارج از محدودهٔ مجاز است.",
        DenyReason::PositionOutOfRange => "موقعیت درخواستی خارج از محدودهٔ فیلم است.",
        DenyReason::Ended => "پخش به پایان رسیده است.",
        DenyReason::NotConnected => "دستگاه متصل نیست.",
    }
}

fn handle_host_notice(inner: &Arc<Inner>, core: &mut CoreState, notice: AuthorityNotice, stable: f64) {
    match notice {
        AuthorityNotice::LocalCommand(cmd) => {
            let _ = core.follower.on_command(cmd, stable);
            core.dirty = true;
        }
        AuthorityNotice::CommandCancelled { command_id, reason } => {
            core.follower.cancel_command(&command_id);
            if let Some(h) = core.host.as_mut() {
                h.host_ready_for = None;
                h.host_declined_for = None;
            }
            inner.notice("info", "countdown_cancelled", format!("شمارش معکوس لغو شد: {}", reason_text(&reason)));
        }
        AuthorityNotice::LocalPrepare(prep) => {
            core.follower.on_prepare(prep.action, prep.target_position_ms, prep.base_rate, &prep.prep_id);
            if let Some(h) = core.host.as_mut() {
                h.host_ready_for = None;
                h.host_declined_for = None;
            }
            // Park the local player at the target so the host can report READY.
            let target = (prep.target_position_ms + core.follower.offset_ms()).max(0.0);
            let seekable = core.loaded.as_ref().map(|l| l.started && l.seekable).unwrap_or(false);
            inner.with_engine(|e| {
                let _ = e.pause();
                if seekable && prep.action != PrepareAction::Hold {
                    let _ = e.seek_absolute(target, true);
                }
            });
            core.dirty = true;
        }
        AuthorityNotice::BarrierStarted { .. } => {
            core.dirty = true;
        }
        AuthorityNotice::BarrierCompleted { .. } => {
            core.dirty = true;
        }
        AuthorityNotice::BarrierFailed { reason, missing, .. } => {
            let names: Vec<String> = missing.iter().map(|d| guest_name(core, d)).collect();
            let who = if names.is_empty() { String::new() } else { format!(" ({})", names.join("، ")) };
            let why: String = if reason.starts_with("not_ready:") { "یکی از دستگاه‌ها اعلام کرد آماده نیست".to_string() } else { reason_text(&reason) };
            inner.notice("warning", "barrier_failed", format!("آماده‌سازی ناموفق بود{who}: {why}"));
            core.dirty = true;
        }
        AuthorityNotice::IntentDenied { device_id, intent, reason } => {
            let _ = intent;
            let name = guest_name(core, &device_id);
            if device_id == core.device_id {
                inner.notice("warning", "intent_denied", format!("درخواست شما رد شد: {}", deny_text(&reason)));
            } else {
                inner.notice("info", "intent_denied", format!("درخواست «{name}» رد شد: {}", deny_text(&reason)));
            }
        }
        AuthorityNotice::ControlRequested { device_id, name } => {
            if let Some(h) = core.host.as_mut() {
                if !h.control_requests.iter().any(|c| c.device_id == device_id) {
                    h.control_requests.push(ControlRequestUi { device_id, name: name.clone() });
                }
            }
            inner.notice("info", "control_request", format!("«{name}» درخواست کنترل پخش را دارد."));
            core.dirty = true;
        }
        AuthorityNotice::ControlChanged { device_id, granted } => {
            if let Some(h) = core.host.as_mut() {
                if granted {
                    h.control_requests.retain(|c| c.device_id != device_id);
                }
            }
            let name = guest_name(core, &device_id);
            if granted {
                inner.notice("info", "control_granted", format!("کنترل پخش به «{name}» داده شد."));
            } else {
                inner.notice("info", "control_revoked", format!("کنترل پخش «{name}» لغو شد."));
            }
            core.dirty = true;
        }
        AuthorityNotice::BufferingWaitStarted { device_id, position_ms } => {
            let name = guest_name(core, &device_id);
            inner.notice("info", "buffering_wait", format!("در انتظار بافر «{name}» در {} (سیاست سخت‌گیرانه)", cinema_core::manual::format_hms(position_ms)));
            core.dirty = true;
        }
        AuthorityNotice::BufferingWaitEnded { resumed } => {
            if resumed {
                inner.notice("info", "buffering_resumed", "بافر کامل شد؛ ادامهٔ پخش هم‌زمان.");
            }
            core.dirty = true;
        }
        AuthorityNotice::BufferingWaitStuck { waited_ms, .. } => {
            inner.notice("warning", "buffering_stuck", format!("بافر یکی از دستگاه‌ها بیش از {} ثانیه طول کشیده است.", (waited_ms / 1000.0).round() as i64));
        }
        AuthorityNotice::ParticipantJoined { .. } => {
            core.dirty = true;
        }
        AuthorityNotice::ParticipantLeft { name, .. } => {
            inner.notice("info", "guest_left", format!("«{name}» نشست را ترک کرد."));
            core.dirty = true;
        }
        AuthorityNotice::MediaMatchUpdated { device_id, result } => {
            let name = guest_name(core, &device_id);
            if result.status.is_blocking() {
                inner.notice("warning", "media_mismatch", format!("فیلم «{name}» با فیلم نشست سازگار نیست؛ پخش تا تأیید شما مسدود است."));
            } else if !result.timeline_compatible {
                inner.notice("info", "media_needs_confirm", format!("فیلم «{name}» نیاز به تأیید دستی شما دارد."));
            } else {
                inner.notice("success", "media_match_ok", format!("فیلم «{name}» با فیلم نشست تطبیق داده شد."));
            }
            core.dirty = true;
        }
        AuthorityNotice::Reaction { name, kind, .. } => {
            inner.emit("app://reaction", ReactionUi { kind, from_name: Some(name), at_ms: inner.wall_ms() });
        }
        AuthorityNotice::Chat { device_id, name, text } => {
            // Chat content is never logged or persisted — only forwarded to the UI event.
            inner.emit(
                "app://chat",
                ChatUi { text, from_name: Some(name), from_device_id: Some(device_id), at_ms: inner.wall_ms() },
            );
        }
        AuthorityNotice::SessionDegraded { degraded } => {
            if degraded {
                inner.notice("warning", "degraded", "ارتباط یکی از مهمان‌ها قطع یا کند شده است (وضعیت: DEGRADED).");
            } else {
                inner.notice("success", "degraded_recovered", "ارتباط همهٔ مهمان‌ها دوباره برقرار است.");
            }
            core.dirty = true;
        }
        AuthorityNotice::StateChanged => {
            core.dirty = true;
        }
        AuthorityNotice::Notice { code, message } => {
            let text = match code.as_str() {
                "media_loaded" => format!("فیلم نشست آماده شد: {message}"),
                "guest_joined" => format!("«{message}» به نشست پیوست."),
                "ready_to_resume" => format!("«{message}» اعلام کرد آمادهٔ ادامهٔ پخش است."),
                "session_ended" => "نشست پایان یافت.".to_string(),
                "host_closed" => "نشست بسته شد.".to_string(),
                _ => message,
            };
            inner.notice("info", &code, text);
            core.dirty = true;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Periodic host tick
// ---------------------------------------------------------------------------------------------

pub fn tick_host(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>, stable: f64, wall: f64) {
    if core.host.is_none() {
        return;
    }
    // 1. Adaptive lead time: network quality estimated only from real guest telemetry OWD.
    let (rtt, jitter) = {
        let h = core.host.as_ref().unwrap();
        (h.owd_ewma_ms * 2.0, h.owd_jitter_ms * 2.0)
    };
    if wall - core.host.as_ref().unwrap().last_quality_update_ms >= 1_000.0 {
        if let Some(h) = core.host.as_mut() {
            h.last_quality_update_ms = wall;
            h.quality_sent = NetworkQuality { rtt_ms: rtt, jitter_ms: jitter, uncertainty_ms: (h.owd_ewma_ms + 10.0).max(10.0) };
            h.authority.set_network_quality(h.quality_sent);
        }
    }
    // 2. Authority tick: barrier timeout, settle, degraded detection, 1 s snapshot broadcast.
    let effects = core.host.as_mut().unwrap().authority.tick(stable);
    process_host_effects(inner, core, effects, stable);
    if core.host.is_none() {
        return;
    }
    // 2b. Host transfer timeouts and migration-window bookkeeping.
    tick_transfer(inner, core, stable);
    // 3. Host readiness for an open barrier.
    host_readiness(inner, core, status, stable);
    if core.host.is_none() {
        return;
    }
    // 4. Countdown text on the native video surface (subtle, cinematic).
    countdown_osd(inner, core, stable, status.is_some());
    // 5. Follower: execute due commands, reconcile and drift-correct the host's own player.
    let local = core.local_playback(status);
    let out = {
        let h = core.host.as_ref().unwrap();
        core.follower.poll(stable, TargetSource::Authority(h.authority.state()), &local)
    };
    apply_player_commands(inner, core, &out.commands);
    record_follower_output(inner, core, &out, stable);
    // 6. Partner position estimate (from the guest's own telemetry).
    let partner_pos = core.host.as_ref().and_then(|h| {
        h.authority
            .guests()
            .filter(|g| g.info.connected)
            .filter_map(|g| g.info.telemetry.as_ref().map(|t| t.estimated_position(stable)))
            .fold(None, |acc: Option<f64>, p| Some(acc.map_or(p, |a| a.max(p))))
    });
    core.last_partner_position_ms = partner_pos;
    // 7. Session phase for the UI.
    let (pending, barrier_open, phase) = {
        let h = core.host.as_ref().unwrap();
        let st = h.authority.state();
        (st.is_pending_at(stable), h.authority.barrier_prep_id().is_some(), st.phase_at(stable))
    };
    let target = if !h_has_media(core) {
        SessionPhase::Idle
    } else if pending {
        SessionPhase::Countdown
    } else if barrier_open {
        SessionPhase::Preparing
    } else {
        match phase {
            PlaybackPhase::Playing | PlaybackPhase::Paused => SessionPhase::Synchronized,
            PlaybackPhase::Buffering => SessionPhase::WaitingForPartner,
            PlaybackPhase::Preparing => SessionPhase::Preparing,
            PlaybackPhase::Idle => SessionPhase::Idle,
            PlaybackPhase::Ended => SessionPhase::Ended,
        }
    };
    set_session_phase(core, target);
    // 8. Rotate the invite before it expires.
    maybe_reissue_invite(inner, core, wall);
}

fn h_has_media(core: &CoreState) -> bool {
    core.host.as_ref().map(|h| h.authority.media().is_some()).unwrap_or(false)
}

fn host_readiness(inner: &Arc<Inner>, core: &mut CoreState, status: Option<&PlayerStatus>, stable: f64) {
    let Some(h) = core.host.as_ref() else { return };
    let Some(barrier) = h.authority.barrier() else { return };
    if !barrier.is_open() {
        return;
    }
    let prep_id = barrier.prep_id.clone();
    let media_revision = barrier.media_revision;
    let action = barrier.action;
    let target = (barrier.target_position_ms + core.follower.offset_ms()).max(0.0);
    if h.host_ready_for.as_deref() == Some(prep_id.as_str()) || h.host_declined_for.as_deref() == Some(prep_id.as_str()) {
        return;
    }
    let Some(st) = status else { return };
    let loaded = core.loaded.as_ref().filter(|l| l.started);
    let loaded_live = loaded.map(|l| l.is_live).unwrap_or(false);
    let rev_ok = action == PrepareAction::Hold || loaded.and_then(|l| l.session_revision) == Some(media_revision);
    let seekable = loaded.map(|l| l.seekable).unwrap_or(false);
    let settled = matches!(st.phase, PlayerPhase::Paused | PlayerPhase::Ready | PlayerPhase::Playing) && !st.loading && !st.buffering && !st.seeking;
    let at_target = !seekable || (st.position_ms - target).abs() <= 350.0;
    let (respond, ready, why) = if loaded.is_none() || loaded_live {
        // Without local media the host can only satisfy a passive "Hold".
        if action == PrepareAction::Hold {
            (true, true, None)
        } else {
            (false, false, None)
        }
    } else if !rev_ok {
        (true, false, Some("media_revision_mismatch"))
    } else if settled && at_target {
        (true, true, None)
    } else {
        (false, false, None)
    };
    if !respond {
        return;
    }
    let host_id = core.device_id.clone();
    let effects = if ready {
        if let Some(h) = core.host.as_mut() {
            h.host_ready_for = Some(prep_id.clone());
        }
        core.host.as_mut().unwrap().authority.handle_ready(
            &host_id,
            ReadyMsg { prep_id, media_revision, position_ms: st.position_ms, buffered_ms: st.cache_duration_ms, ready: true },
            stable,
        )
    } else {
        let reason = why.unwrap_or("not_ready").to_string();
        let Some(h) = core.host.as_mut() else { return };
        h.host_declined_for = Some(prep_id.clone());
        h.authority.handle_not_ready(&host_id, NotReadyMsg { prep_id, media_revision, reason }, stable)
    };
    process_host_effects(inner, core, effects, stable);
}

pub fn countdown_osd(inner: &Arc<Inner>, core: &mut CoreState, host_now: f64, has_engine_media: bool) {
    let osd: Option<(i64, CommandAction)> = {
        let Some(h) = core.host.as_ref() else { return };
        let st = h.authority.state();
        match &st.scheduled {
            Some(cmd) if cmd.countdown_ms > 0 && cmd.execute_at_host_ms > host_now => {
                let rem = ((cmd.execute_at_host_ms - host_now) / 1000.0).ceil() as i64;
                Some((rem.clamp(0, 99), cmd.action))
            }
            _ => None,
        }
    };
    let key = osd.map(|(r, _)| r);
    if key == core.last_countdown_osd {
        return;
    }
    core.last_countdown_osd = key;
    if !has_engine_media {
        return;
    }
    if let Some((rem, action)) = osd {
        let verb = match action {
            CommandAction::Play | CommandAction::Resume => "شروع پخش",
            CommandAction::Pause => "توقف پخش",
            CommandAction::Seek => "پرش",
            CommandAction::SetRate => "تغییر سرعت",
            CommandAction::LoadMedia => "بارگذاری",
        };
        let text = if rem <= 0 { verb.to_string() } else { format!("{verb}  •  {rem}") };
        inner.with_engine(|e| e.show_text(&text, 1150));
    }
}

pub fn record_follower_output(inner: &Arc<Inner>, core: &mut CoreState, out: &FollowerOutput, now_host_ms: f64) {
    // Never report a "drift" or "target" before the device actually has a real target.
    let was_correcting = core.last_follower_correction.abs() > 1e-9;
    core.last_follower_drift_ms = out.drift_ms;
    core.last_follower_correction = out.rate_correction;
    core.last_follower_target_ms = out.target_position_ms;
    core.last_follower_expected_rate = out.expected_rate;
    core.last_follower_had_target = out.has_target;
    if let Some(d) = out.drift_ms {
        core.diag.record_drift(now_host_ms, d);
    }
    let now_correcting = out.rate_correction.abs() > 1e-9;
    if !was_correcting && now_correcting {
        core.diag.soft_adjustments += 1;
    }
    let hard = core.follower.hard_resync_count();
    if hard > core.diag.hard_resyncs {
        core.diag.hard_resyncs = hard;
        let _ = inner;
    }
}


/// UI-facing session phase for the host, derived from the authoritative state (the host has no
/// follower FSM, so `session_fsm` is not driven directly while hosting).
pub fn host_phase(a: &cinema_core::session::SessionAuthority, host_now: f64) -> cinema_core::statemachine::SessionPhase {
    use cinema_core::state::PlaybackPhase;
    use cinema_core::statemachine::SessionPhase;
    if a.is_ended() {
        return SessionPhase::Ended;
    }
    if a.is_degraded() {
        return SessionPhase::Degraded;
    }
    let st = a.state();
    if let Some(b) = a.barrier() {
        if !b.closed && !b.cancelled {
            let counting = st
                .scheduled
                .as_ref()
                .map(|c| c.execute_at_host_ms - host_now <= c.countdown_ms as f64 + 50.0)
                .unwrap_or(false);
            return if counting { SessionPhase::Countdown } else { SessionPhase::Preparing };
        }
    }
    match st.phase {
        PlaybackPhase::Preparing => SessionPhase::Preparing,
        PlaybackPhase::Playing => SessionPhase::Synchronized,
        PlaybackPhase::Buffering => SessionPhase::Resyncing,
        PlaybackPhase::Ended => SessionPhase::Ended,
        PlaybackPhase::Idle | PlaybackPhase::Paused => SessionPhase::Ready,
    }
}


// ---------------------------------------------------------------------------------------------
// Host transfer: old host proposes → target accepts (with its own server invite) → COMMIT
// ---------------------------------------------------------------------------------------------

fn transfer_error(inner: &Arc<Inner>, core: &CoreState, device_id: &str, code: &str, message: &str) {
    if let Some(h) = core.host.as_ref() {
        let env = Envelope::new(Message::Error(ProtocolError { code: code.into(), message: message.into(), fatal: false }))
            .with_session(&h.session_id, h.epoch);
        h.ctl.send_to_device(device_id, env);
    }
    let _ = inner;
}

/// Host UI action: ask a connected guest to take over as host. The timeline is paused at once
/// and the authority is frozen until the target accepts (commit) or declines / times out.
pub fn propose_transfer(inner: &Arc<Inner>, core: &mut CoreState, target_device_id: &str) -> Result<(), String> {
    let stable = inner.host_stable_ms();
    let (session_id, epoch, host_id) = {
        let h = core.host.as_ref().ok_or("نشست میزبانی فعال نیست.")?;
        if h.transfer.is_some() {
            return Err("یک انتقال میزبانی در جریان است.".into());
        }
        if h.authority.is_ended() {
            return Err("نشست پایان یافته است.".into());
        }
        if target_device_id == core.device_id {
            return Err("نمی‌توانید میزبانی را به خودتان منتقل کنید.".into());
        }
        let Some(g) = h.authority.guest(target_device_id) else {
            return Err("دستگاه انتخاب‌شده مهمان این نشست نیست.".into());
        };
        if !g.info.connected {
            return Err("دستگاه انتخاب‌شده متصل نیست.".into());
        }
        if h.authority.barrier().map(|b| !b.closed && !b.cancelled).unwrap_or(false) {
            return Err("تا پایان آماده‌سازی/شمارش معکوس فعلی صبر کنید.".into());
        }
        (h.session_id.clone(), h.epoch, host_id_of(core))
    };
    // Freeze: pause the timeline now (authority state + SchedulePause to every guest).
    let effects = core.host.as_mut().unwrap().authority.handle_intent(&host_id, UserIntent::Pause, stable);
    process_host_effects(inner, core, effects, stable);
    let Some(h) = core.host.as_mut() else { return Err("نشست میزبانی فعال نیست.".into()) };
    let target_name = h.authority.guest(target_device_id).map(|g| g.info.name.clone()).unwrap_or_else(|| "مهمان".into());
    let new_epoch = epoch + 1;
    let preview = h.authority.state().clone();
    let propose = HostTransferMsg {
        phase: HostTransferPhase::Propose,
        new_epoch,
        new_host_device_id: target_device_id.into(),
        state: Some(preview),
        handoff: None,
        reason: None,
    };
    let env = Envelope::new(Message::HostTransfer(propose)).with_session(&session_id, epoch);
    if !h.ctl.send_to_device(target_device_id, env) {
        return Err("ارسال پیشنهاد انتقال به مهمان ممکن نشد.".into());
    }
    h.transfer = Some(HostTransferOut {
        target_device_id: target_device_id.into(),
        target_name: target_name.clone(),
        new_epoch,
        phase: TransferOutPhase::Proposed,
        started_ms: stable,
        invite_code: None,
        new_host_name: None,
        invite: None,
    });
    inner.notice("info", "transfer_proposed", format!("انتقال میزبانی به «{target_name}» پیشنهاد شد؛ در انتظار پذیرش… (پخش موقتاً متوقف شد)"));
    core.dirty = true;
    Ok(())
}

fn host_id_of(core: &CoreState) -> String {
    core.host.as_ref().map(|h| h.authority.host_device_id().to_string()).unwrap_or_else(|| core.device_id.clone())
}

/// Host UI action: cancel a pending proposal (no-op once the target accepted and commit started).
pub fn cancel_transfer(inner: &Arc<Inner>, core: &mut CoreState) {
    let info = core.host.as_ref().and_then(|h| h.transfer.as_ref().map(|t| (h.session_id.clone(), h.epoch, t.phase, t.target_device_id.clone(), t.new_epoch)));
    let Some((sid, epoch, phase, target, new_epoch)) = info else { return };
    if phase == TransferOutPhase::Proposed {
        if let Some(h) = core.host.as_ref() {
            let abort = HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch, new_host_device_id: target.clone(), state: None, handoff: None, reason: Some("cancelled".into()) };
            let env = Envelope::new(Message::HostTransfer(abort)).with_session(&sid, epoch);
            h.ctl.send_to_device(&target, env);
        }
    }
    if let Some(h) = core.host.as_mut() {
        h.transfer = None;
    }
    inner.notice("info", "transfer_cancelled", "انتقال میزبانی لغو شد؛ نشست با شما به‌عنوان میزبان ادامه می‌یابد.");
    core.dirty = true;
}

fn handle_guest_transfer_message(inner: &Arc<Inner>, core: &mut CoreState, from_device: &str, msg: HostTransferMsg, stable: f64) {
    let Some((sid, epoch, target_id, new_epoch, phase)) = core.host.as_ref().and_then(|h| h.transfer.as_ref().map(|t| (h.session_id.clone(), h.epoch, t.target_device_id.clone(), t.new_epoch, t.phase))) else {
        // No transfer in flight: the only meaningful message would be an unsolicited ACCEPT/ABORT.
        if matches!(msg.phase, HostTransferPhase::Accept | HostTransferPhase::Abort) {
            transfer_error(inner, core, from_device, "no_transfer_in_flight", "no host transfer is in progress");
        }
        return;
    };
    if from_device != target_id || msg.new_host_device_id != target_id {
        transfer_error(inner, core, from_device, "transfer_not_allowed", "only the chosen target may answer");
        return;
    }
    match msg.phase {
        HostTransferPhase::Accept => {
            if phase != TransferOutPhase::Proposed {
                return;
            }
            if let Err(reason) = validate_host_transfer_accept(&msg, epoch, &target_id) {
                transfer_error(inner, core, from_device, "transfer_invalid", reason);
                return;
            }
            let Some(handoff) = msg.handoff.clone() else {
                transfer_error(inner, core, from_device, "transfer_invalid", "missing_handoff");
                return;
            };
            let invite = match parse_invite(&handoff.invite_code) {
                Ok(inv) if inv.session_id == sid => inv,
                _ => {
                    abort_transfer(inner, core, "transfer_invalid_handoff", "دعوت‌نامهٔ میزبان جدید نامعتبر بود؛ انتقال لغو شد و نشست با شما ادامه می‌یابد.");
                    return;
                }
            };
            if msg.new_epoch != new_epoch {
                abort_transfer(inner, core, "transfer_invalid_epoch", "پاسخ انتقال با نسخهٔ مورد انتظار هم‌خوان نبود؛ انتقال لغو شد.");
                return;
            }
            commit_transfer(inner, core, &handoff, invite, stable);
        }
        HostTransferPhase::Abort => {
            let reason = msg.reason.clone().unwrap_or_else(|| "declined".into());
            let text = if reason == "declined" {
                "مهمان پیشنهاد انتقال میزبانی را نپذیرفت؛ نشست با شما به‌عنوان میزبان ادامه می‌یابد.".to_string()
            } else {
                "انتقال میزبانی توسط دستگاه مقابل لغو شد؛ نشست با شما ادامه می‌یابد.".to_string()
            };
            abort_transfer(inner, core, "transfer_aborted", &text);
        }
        _ => {}
    }
}

fn abort_transfer(inner: &Arc<Inner>, core: &mut CoreState, code: &str, text: &str) {
    if let Some(h) = core.host.as_mut() {
        h.transfer = None;
    }
    inner.notice("warning", code, text.to_string());
    core.dirty = true;
}

/// Commit the hand-off: freeze, broadcast COMMIT (with the new host's invite) to every guest,
/// end the old authority for good, then quietly stop the old listener and join the new host.
fn commit_transfer(inner: &Arc<Inner>, core: &mut CoreState, handoff: &HostHandoff, _invite: ParsedInvite, stable: f64) {
    let new_epoch = match core.host.as_ref().and_then(|h| h.transfer.as_ref().map(|t| t.new_epoch)) {
        Some(e) => e,
        None => return,
    };
    let Some(h) = core.host.as_mut() else { return };
    h.transfer.as_mut().map(|t| t.phase = TransferOutPhase::Accepted);
    let (handed, effects) = h.authority.commit_transfer_state(stable);
    process_host_effects(inner, core, effects, stable);
    let Some(h) = core.host.as_ref() else { return };
    let target_id = h.transfer.as_ref().map(|t| t.target_device_id.clone()).unwrap_or_default();
    let commit = HostTransferMsg {
        phase: HostTransferPhase::Commit,
        new_epoch,
        new_host_device_id: target_id,
        state: Some(handed),
        handoff: Some(handoff.clone()),
        reason: None,
    };
    // Envelope keeps the OLD epoch: guests still scope by session id, and the new state inside
    // the COMMIT carries the new epoch (which is what advances their epoch guard).
    let env = Envelope::new(Message::HostTransfer(commit)).with_session(&h.session_id, h.epoch);
    let reached = h.ctl.broadcast(&env);
    let sid = h.session_id.clone();
    let ctl = h.ctl.clone();
    let tokens = h.ctl.tokens.clone();
    let new_host_name = handoff.host_name.clone();
    let invite_code = handoff.invite_code.clone();

    // ---- The old authority ends here. Nothing below can issue an authoritative command. ----
    tokens.revoke_all_guests();
    let _ = inner.store.finish_session(&sid, inner.wall_ms(), Some("host_transferred"));
    core.host = None;
    core.reset_for_solo();
    core.last_countdown_osd = None;
    inner.notice("info", "host_transferred", format!("میزبانی به «{new_host_name}» منتقل شد؛ این دستگاه به‌عنوان مهمان به میزبان جدید می‌پیوندد…"));
    core.dirty = true;
    tracing::info!("host transfer committed: new_epoch={new_epoch} guests_reached={reached}");

    let inner2 = inner.clone();
    tauri::async_runtime::spawn(async move {
        // Give the queued COMMIT frames time to leave the sockets, then stop the old listener
        // WITHOUT SESSION_END (guests are migrating, not being dropped) and join the new host.
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        ctl.shutdown_quiet();
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let opts = JoinOptions { invite: Some(invite_code), host: None, port: None, session_id: None, token: None, tls: None };
        if let Err(e) = crate::runtime::guest::join_async(inner2.clone(), opts).await {
            inner2.notice("error", "transfer_join_failed", format!("پیوستن به میزبان جدید ممکن نشد: {e}"));
        }
    });
}

fn tick_transfer(inner: &Arc<Inner>, core: &mut CoreState, stable: f64) {
    // 1. Proposal timeout: the target never answered → abort and stay host.
    let timed_out = core.host.as_ref().and_then(|h| h.transfer.as_ref().map(|t| (t.phase, t.started_ms, t.target_device_id.clone(), t.new_epoch))).filter(|(phase, started, _, _)| *phase == TransferOutPhase::Proposed && stable - *started > HOST_TRANSFER_PROPOSE_TIMEOUT_MS);
    if let Some((_, _, target, new_epoch)) = timed_out {
        if let Some(h) = core.host.as_ref() {
            let abort = HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch, new_host_device_id: target.clone(), state: None, handoff: None, reason: Some("timeout".into()) };
            let env = Envelope::new(Message::HostTransfer(abort)).with_session(&h.session_id, h.epoch);
            h.ctl.send_to_device(&target, env);
        }
        if let Some(h) = core.host.as_mut() {
            h.transfer = None;
        }
        inner.notice("warning", "transfer_timeout", "مهمان در مهلت مقرر پیشنهاد انتقال میزبانی را نپذیرفت؛ نشست با شما ادامه می‌یابد.");
        core.dirty = true;
    }

    // 2. Migration window bookkeeping (new-host side): while open, only expected devices are
    //    admitted through the migration token. Once everyone arrived (or the window elapsed) the
    //    token becomes an ordinary approved token so migrated guests can reconnect later.
    let finalize = match core.host.as_ref().and_then(|h| h.migration.as_ref()) {
        Some(m) => m.expected.iter().all(|d| m.joined.iter().any(|x| x == d)) || stable > m.expires_at_ms,
        None => false,
    };
    if finalize {
        if let Some(h) = core.host.as_mut() {
            if let Some(m) = h.migration.take() {
                h.ctl.tokens.approve(&m.token);
                tracing::debug!("host transfer migration window closed ({} of {} joined)", m.joined.len(), m.expected.len());
            }
        }
        core.dirty = true;
    }
}

// ---------------------------------------------------------------------------------------------
// Host transfer: the guest that accepted prepares its own server and later becomes host
// ---------------------------------------------------------------------------------------------

/// Prepare the new host's embedded server (bind on an allowed private address, ephemeral port,
/// migration invite). Runs off the runtime loop; sends `RuntimeEvent::TransferPrepared`.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_transfer_host_async(
    inner: Arc<Inner>,
    session_id: String,
    new_epoch: u64,
    expected: Vec<ExpectedGuest>,
    media: Option<MediaDescriptor>,
    control_mode: ControlMode,
    buffering_policy: BufferingPolicy,
) {
    let ts = cinema_net::TailscaleCli::new().status().await;
    let interfaces = cinema_net::list_interfaces();
    let prep = async {
        let plan = choose_bind("auto", &ts, &interfaces).map_err(|e| format!("انتخاب نشانی سرور جدید ممکن نشد: {e}"))?;
        let clock_for_server = inner.clock.clone();
        let host_time: cinema_net::server::HostTimeFn = Arc::new(move || clock_for_server.lock().unwrap().stable_wall_ms());
        // Port 0: the OS picks a free port (the old host may share the machine in tests).
        let cfg = ServerConfig { auth_timeout_ms: 180_000, ..ServerConfig::new(plan.ip(), 0, session_id.clone(), host_time) };
        let mut handle = start_server(cfg).await.map_err(|e| format!("راه‌اندازی سرور میزبان جدید ممکن نشد: {e}"))?;
        let local_addr = handle.local_addr;
        let ctl = handle.ctl.clone();
        let tokens = handle.ctl.tokens.clone();
        let token = tokens.issue_invite("مهاجرت میزبان", inner.wall_ms(), HOST_TRANSFER_MIGRATION_WINDOW_MS + 12.0 * 3600.0 * 1000.0);
        let hosts = plan.hosts();
        let primary = hosts.first().cloned().unwrap_or_else(|| local_addr.ip().to_string());
        let invite_code = make_invite_code(&session_id, &primary, local_addr.port(), &token);
        let generation = inner.net_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let tx = inner.central_tx.clone();
        tauri::async_runtime::spawn(async move {
            while let Some(event) = handle.events.recv().await {
                if tx.send(RuntimeEvent::Server { generation, event }).is_err() {
                    break;
                }
            }
        });
        Ok::<PendingHostActivation, String>(PendingHostActivation {
            server_generation: generation,
            session_id,
            epoch: new_epoch,
            token,
            expected,
            media,
            control_mode,
            buffering_policy,
            addresses: hosts,
            bind_ip: plan.ip().to_string(),
            net_kind: plan.kind(),
            ctl,
            invite_code,
            created_ms: inner.mono_ms(),
            buffered_joins: Vec::new(),
        })
    }
    .await;
    match prep {
        Ok(act) => {
            let _ = inner.central_tx.send(RuntimeEvent::TransferPrepared { ok: Ok(Box::new(act)) });
        }
        Err(e) => {
            let _ = inner.central_tx.send(RuntimeEvent::TransferPrepared { ok: Err(e) });
        }
    }
}

/// Handle the outcome of the server preparation on the guest that accepted the transfer.
pub fn on_transfer_prepared(inner: &Arc<Inner>, core: &mut CoreState, ok: Result<Box<PendingHostActivation>, String>) {
    let eligible = core.guest.as_ref().and_then(|g| g.host_transfer_state.as_ref()).map(|t| t.target_is_me && t.accepted && t.preparing && t.migration.is_none()).unwrap_or(false);
    if !eligible {
        if let Ok(act) = ok {
            act.ctl.shutdown_quiet();
        }
        return;
    }
    match ok {
        Ok(act) => {
            let device_id = core.device_id.clone();
            let device_name = core.device_name.clone();
            let accept = HostTransferMsg {
                phase: HostTransferPhase::Accept,
                new_epoch: act.epoch,
                new_host_device_id: device_id.clone(),
                state: None,
                handoff: Some(HostHandoff { invite_code: act.invite_code.clone(), host_name: device_name }),
                reason: None,
            };
            let sent = core.guest.as_ref().map(|g| g.ctl.send(Message::HostTransfer(accept))).is_some();
            if sent {
                tracing::debug!("transfer accepted locally; waiting for COMMIT on port {}", act.addresses.first().map(|s| s.as_str()).unwrap_or("?"));
                core.pending_activation = Some(*act);
                core.dirty = true;
            } else {
                act.ctl.shutdown_quiet();
                if let Some(g) = core.guest.as_mut() {
                    g.host_transfer_state = None;
                }
                inner.notice("error", "transfer_prepare_failed", "ارسال پذیرش انتقال ممکن نشد (اتصال به میزبان قطع شد).");
            }
        }
        Err(e) => {
            if let Some(g) = core.guest.as_mut() {
                if let Some(t) = g.host_transfer_state.as_mut() {
                    t.accepted = false;
                    t.preparing = false;
                }
                let epoch = g.epoch + 1;
                let me = core.device_id.clone();
                g.ctl.send(Message::HostTransfer(HostTransferMsg { phase: HostTransferPhase::Abort, new_epoch: epoch, new_host_device_id: me, state: None, handoff: None, reason: Some("prepare_failed".into()) }));
            }
            inner.notice("error", "transfer_prepare_failed", e);
            core.dirty = true;
        }
    }
}

/// Turn this device (previously the guest chosen as the new host) into the authoritative host
/// once the old host's COMMIT arrives. Called from the guest message handler.
pub fn activate_transferred_host(inner: &Arc<Inner>, core: &mut CoreState, commit: &HostTransferMsg) {
    let Some(act) = core.pending_activation.take() else {
        return;
    };
    let refuse = |inner: &Arc<Inner>, act: PendingHostActivation, why: &str| {
        act.ctl.shutdown_quiet();
        inner.notice("error", "transfer_commit_invalid", format!("انتقال میزبانی نامعتبر بود ({why})؛ این دستگاه میزبان نشد."));
        let _ = act;
    };
    let Some(handed) = commit.state.clone() else {
        refuse(inner, act, "missing_state");
        return;
    };
    if commit.new_host_device_id != core.device_id || commit.new_epoch != act.epoch || handed.epoch != act.epoch {
        refuse(inner, act, "epoch_or_target_mismatch");
        return;
    }
    let stable = inner.host_stable_ms();
    let wall = inner.wall_ms();
    let device_id = core.device_id.clone();
    let device_name = core.device_name.clone();
    let (countdown_ms, lead) = (core.prefs.network_countdown_ms, core.prefs.lead_config());

    // Leave the guest role silently: the old host has committed and stops its server.
    if let Some(g) = core.guest.take() {
        g.ctl.close();
    }
    core.reset_for_solo();
    core.pending_activation = None;

    let mut authority = SessionAuthority::new(act.session_id.clone(), act.epoch, device_id.clone(), device_name.clone(), act.control_mode, act.buffering_policy, AuthorityConfig { lead, network_countdown_ms: countdown_ms, ..AuthorityConfig::default() });
    let effects = authority.restore_after_transfer(act.media.clone(), handed, stable);
    let media_rev = authority.media_revision();
    let expected: Vec<String> = act.expected.iter().map(|g| g.device_id.clone()).collect();
    let host_rt = HostRuntime {
        generation: act.server_generation,
        shutdown: None,
        auto_approve: false,
        session_id: act.session_id.clone(),
        epoch: act.epoch,
        authority,
        ctl: act.ctl.clone(),
        net_kind: act.net_kind,
        bind_ip: act.bind_ip.clone(),
        addresses: act.addresses.clone(),
        invite: None,
        pending_guests: Vec::new(),
        pending_tokens: std::collections::HashMap::new(),
        control_requests: Vec::new(),
        started_at_ms: wall,
        host_ready_for: None,
        host_declined_for: None,
        last_quality_update_ms: 0.0,
        last_invite_reissue_ms: wall,
        degraded_notified: false,
        owd_ewma_ms: 0.0,
        owd_jitter_ms: 0.0,
        last_owd_ms: None,
        quality_sent: NetworkQuality::default(),
        transfer: None,
        migration: Some(MigrationState {
            token: act.token.clone(),
            expected,
            joined: Vec::new(),
            expires_at_ms: stable + HOST_TRANSFER_MIGRATION_WINDOW_MS,
            invite_code: act.invite_code.clone(),
        }),
    };
    core.host = Some(host_rt);
    core.mode = Mode::Host;
    core.session_fsm.set(SessionPhase::Ready);
    if let Some(l) = core.loaded.as_mut() {
        l.session_revision = Some(media_rev);
    }
    process_host_effects(inner, core, effects, stable);
    let _ = inner.store.record_session(&SessionRecord {
        id: None,
        session_id: act.session_id.clone(),
        role: "host".into(),
        peer_name: Some("host_transfer".into()),
        media_title: core.loaded.as_ref().map(|l| l.title()),
        started_at_ms: wall,
        ended_at_ms: None,
        mode: "host".into(),
        summary: Some("host_transfer_in".into()),
    });
    core.session_started_at_ms = Some(wall);
    core.session_summary_notes.clear();
    let net_label = match act.net_kind {
        NetKind::Tailscale => "Tailscale",
        NetKind::Lan => "شبکهٔ محلی",
        NetKind::Loopback => "Loopback (آزمایشی)",
    };
    inner.notice("success", "transfer_completed", format!("نقش میزبان به این دستگاه منتقل شد (زمان‌بندی: {net_label} · {}). پخش متوقف است؛ برای ادامه دکمهٔ پخش را بزنید.", act.bind_ip));
    tracing::info!("host transfer activated: epoch={} bind={} buffered_joins={}", act.epoch, act.bind_ip, act.buffered_joins.len());
    // Joins that arrived on the new server between ACCEPT and COMMIT were buffered: process them
    // now that the authority exists.
    for bj in act.buffered_joins {
        process_join_request(inner, core, bj, stable);
    }
    core.dirty = true;
}

/// Buffer a server event that arrives before the accepting guest has activated its authority.
pub fn buffer_activation_event(core: &mut CoreState, generation: u64, event: cinema_net::ServerEvent) {
    let Some(act) = core.pending_activation.as_mut() else { return };
    if act.server_generation != generation {
        return;
    }
    if let cinema_net::ServerEvent::JoinRequest { conn_id, session_id, token, device_id, device_name, reconnect } = event {
        if act.buffered_joins.len() < 64 {
            act.buffered_joins.push(BufferedJoin { conn_id, session_id, token, device_id, device_name, reconnect });
        }
    }
}

#[cfg(test)]
mod bind_tests {
    use super::*;
    use cinema_net::tailscale::{TailscaleState, TailscaleStatus};

    fn running_tailscale(ip: &str) -> TailscaleStatus {
        TailscaleStatus {
            state: Some(TailscaleState::Running),
            installed: true,
            backend_state: "Running".into(),
            self_ip: Some(ip.into()),
            self_dns_name: Some("kavi-laptop.tailnet-abc.ts.net.".into()),
            ..Default::default()
        }
    }

    #[test]
    fn auto_prefers_tailscale_when_connected() {
        let ts = running_tailscale("100.64.12.34");
        let plan = choose_bind("auto", &ts, &[]).expect("auto bind");
        assert_eq!(plan.kind(), NetKind::Tailscale);
        assert_eq!(plan.ip().to_string(), "100.64.12.34");
        let hosts = plan.hosts();
        assert!(hosts.iter().any(|h| h == "kavi-laptop.tailnet-abc.ts.net."));
        assert!(hosts.iter().any(|h| h == "100.64.12.34"));
    }

    #[test]
    fn auto_falls_back_when_tailscale_not_installed_or_not_running() {
        let not_installed = TailscaleStatus { installed: false, state: Some(TailscaleState::NotInstalled), ..Default::default() };
        let plan = choose_bind("auto", &not_installed, &[]).expect("auto bind without tailscale");
        assert_ne!(plan.kind(), NetKind::Tailscale);
        // Whatever is chosen must stay on a private/loopback address (never wildcard/public).
        assert!(cinema_net::is_allowed_bind_ip(plan.ip()));
        let stopped = TailscaleStatus { state: Some(TailscaleState::NotRunning), installed: true, self_ip: Some("100.64.12.34".into()), ..Default::default() };
        assert_ne!(choose_bind("auto", &stopped, &[]).unwrap().kind(), NetKind::Tailscale, "a stopped tailscale must not be used even if an old IP is cached");
        // The stored 100.x address is only usable while the backend reports Running.
        assert!(choose_bind("tailscale", &stopped, &[]).is_err());
    }

    #[test]
    fn auto_ignores_public_or_foreign_self_ip_even_when_running() {
        for bad in ["8.8.8.8", "0.0.0.0", "192.168.1.50", "not-an-ip"] {
            let ts = running_tailscale(bad);
            let plan = choose_bind("auto", &ts, &[]).expect("auto bind");
            assert_ne!(plan.kind(), NetKind::Tailscale, "{bad} must not be treated as a tailnet address");
            assert!(cinema_net::is_allowed_bind_ip(plan.ip()));
        }
    }

    #[test]
    fn requested_tailscale_needs_a_running_tailnet_address() {
        let ts = running_tailscale("100.100.1.2");
        let plan = choose_bind("Tailscale", &ts, &[]).expect("explicit tailscale");
        assert_eq!(plan.kind(), NetKind::Tailscale);
        assert_eq!(plan.ip().to_string(), "100.100.1.2");
        let none = TailscaleStatus::default();
        assert!(choose_bind("tailscale", &none, &[]).is_err());
    }

    #[test]
    fn public_and_wildcard_bind_addresses_are_rejected() {
        let none = TailscaleStatus::default();
        for bad in ["0.0.0.0", "::", "8.8.8.8", "1.1.1.1", "203.0.113.5", "example.com"] {
            assert!(choose_bind(bad, &none, &[]).is_err(), "{bad} must be rejected");
        }
        let lo = choose_bind("loopback", &none, &[]).expect("loopback");
        assert_eq!(lo.kind(), NetKind::Loopback);
        assert!(lo.ip().is_loopback());
    }

    #[test]
    fn explicit_tailscale_ip_is_accepted_as_private() {
        let none = TailscaleStatus::default();
        let plan = choose_bind("100.64.5.6", &none, &[]).expect("explicit 100.64/10 address");
        assert_eq!(plan.kind(), NetKind::Tailscale);
        assert_eq!(plan.ip().to_string(), "100.64.5.6");
    }
}

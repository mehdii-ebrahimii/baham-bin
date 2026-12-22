# ADR 0003 — Serverless watch-together: an embedded WebSocket server bound only to private addresses

**Status:** Accepted · **Date:** 2026-12-20

## Context

Baham Bin must synchronise playback between two (or a few) devices without any external server,
VPS, relay, database server, account system or analytics. The devices may be anywhere: on the same
LAN, or on different networks where both are members of the same Tailscale tailnet (WireGuard
mesh with MagicDNS). Devices may also be completely offline, in which case **Manual Time Sync**
(cards / `BBMS1` sync codes) is used instead.

Requirements from the brief:
- No public exposure of the embedded server; never bind to all interfaces in the normal case.
- No Funnel, no tailnet changes, no Tailscale credentials stored or passed around.
- Guests must be approved by the host; invites are high-entropy, expire, can be rotated and revoked.
- The protocol may never read peer files, open peer URLs, or execute shell commands.
- TLS validation must never be disabled to simplify connections.

## Decision

1. **The host process embeds an Axum WebSocket server** (`crates/cinema-net/src/server.rs`) using
   `axum` 0.8 (`ws`, `http1`, `tokio`) on `/ws`, speaking JSON envelopes over WebSocket text frames.
   The server lives only while a Host Session is active; `ServerCtl::shutdown()` closes every
   connection with `SESSION_END` and stops the listener when the session ends.
2. **Bind address is an explicit IP literal** chosen by the host UI: the Tailscale interface
   address (if `tailscale status --json` reports `Running` with a `100.64.0.0/10` / `fd7a:115c:a1e0::/48`
   address), a private LAN address (`192.168/16`, `10/8`, `172.16/12`, IPv6 ULA), or loopback
   (`127.0.0.1`) for same-device tests. The "Auto" choice prefers Tailscale → physical LAN →
   loopback. `choose_bind` (`src-tauri/src/runtime/host.rs`) and `is_allowed_bind_ip`
   (`crates/cinema-net/src/lan.rs`) refuse wildcard and public addresses before any socket is
   opened; `lan_interfaces()` sorts real interfaces ahead of virtual bridges (docker0, br-, veth…).
   The bound address(es) and port (default 47821) are shown in the UI.
3. **Tailscale integration is CLI usage with fixed argument lists**
   (`crates/cinema-net/src/tailscale.rs`, `src-tauri/src/tailscale_install.rs`): the networking
   layer runs the installed `tailscale` binary read-only (`status --json`, `ip -4`, `ping`,
   `netcheck`) via `tokio::process::Command` (no shell) and parses output defensively (invalid
   JSON → `Unknown`, never a crash). Two user-initiated actions go beyond reads, both reachable
   only from the local UI: (a) the optional in-app installer downloads the official package from
   Tailscale's signed apt repository (official host, or the USTC mirror of the same repository
   when the official host is unreachable), verifies the pinned archive signing-key fingerprint
   with `gpgv` on `InRelease`, checks Packages.gz and the `.deb` against SHA-256 values from the
   signed index, and installs it through `pkexec` + one fixed root script (`install`,
   `apt-get install` of the verified local `.deb`, `systemctl enable --now tailscaled`,
   `tailscale set --operator=<user>`); (b) the login flow runs `tailscale up`, shows the printed
   `https://login.tailscale.com/a/…` URL in the app (validated; opened with `xdg-open` only on
   explicit user action) and polls `status` until it reports Running. Nothing calls `down`,
   `serve`, `funnel`, route/exit-node or DNS settings, and no Tailscale password, API key or auth
   token is stored or logged.
4. **Authentication = invite token + host approval.** Starting a session creates an invite:
   - token: 256 bits from the OS CSPRNG, base64url, stored only in memory (`TokenStore`);
   - invite code: self-contained `BBINV1.<base64url payload>.<checksum>` carrying host address,
     port, session id and token — no lookup service;
   - TTL 2 hours, one-use for new guests, rotate/revoke from the host UI, revoke-all on stop;
   - a guest connection starts unauthenticated, must send `HELLO`/`JOIN` within the hello timeout,
     and — unless auto-approve is on — stays in `pending` until the host clicks Approve (the
     connection stays open while pending, the auth timer restarts, and pre-auth heartbeats are
     acknowledged without counting as failures).
   - rejected / revoked / expired / kicked / rate-limited joins receive a typed reason and close.
5. **Transport security.** The embedded server speaks `ws://` only; no certificate management and no
   "accept invalid certificates" shortcut exists anywhere in the codebase. On a tailnet the
   WebSocket runs inside Tailscale's WireGuard tunnel, which provides end-to-end encryption and
   device authentication between tailnet members. LAN binding is an explicit host choice, only
   reachable from the same private subnet, and is protected by the high-entropy invite token plus
   the human approval step. Native TLS (`wss://`) on LAN is listed as future work in ROADMAP.md.
6. **The protocol carries timeline and metadata only.** Media travels never; each device opens its
   own local copy. Guest file paths are never sent. URLs opened by the user are never forwarded.
   Peer-provided strings are validated, length-limited and rendered as text (never HTML).

## Consequences

- **Positive:** zero infrastructure, works on trains/LANs/tailnets, the host is the single source
  of truth, the attack surface is a single private socket with a strict protocol, and there are no
  secrets at rest.
- **Negative / residual risk:** plain-LAN mode relies on token secrecy and the approval prompt, so
  the UI states that explicitly and defaults to Tailscale when available; WebSocket over LAN is not
  encrypted at the transport layer. Pending approvals are bounded by timeouts and rate limits.
- **In-app onboarding:** the installer + login wizard (`tailscale_install.rs`,
  `TailscaleInstallModal.svelte`) shows download and install progress inside the app window and
  obtains the root step through the OS authentication dialog (`pkexec`); the terminal script
  (`scripts/install-tailscale-ubuntu.sh`) remains as an equivalent manual path.
- **Operational:** the host must stay online for the session. An advanced Host Transfer (ADR 0005)
  lets the host hand authority to a chosen guest: the guest pre-starts an equivalent embedded server
  under the same binding rules (private address only, ephemeral port), the old server is stopped
  with `shutdown_quiet` (no `SESSION_END`), and the old host and guests rejoin through a short-lived
  migration invite. Without a transfer, guests can continue with Hybrid Sync (offline manual
  contract).

## Alternatives considered

- **Central rendezvous/signalling server or WebRTC:** rejected — requires external infrastructure,
  accounts, NAT traversal services; conflicts with "no external server".
- **Tailscale Funnel / public listener:** rejected — publicly exposes the device; explicitly out of
  scope.
- **Discovering peers by UDP broadcast on the LAN:** rejected as primary path — leaks presence and
  is unreliable across networks; the invite code already carries the address.
- **LAN TLS with self-signed certificates:** deferred — certificate pinning UX (comparing
  fingerprints over a side channel) adds friction that Tailscale already removes; LAN remains an
  explicit opt-in with documented residual risk.

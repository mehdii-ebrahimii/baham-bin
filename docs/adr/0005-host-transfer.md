# ADR 0005 — Host Transfer: two-party authority hand-off with a new epoch

**Status:** Accepted · **Date:** 2026-12-20

## Context

The brief lists "Host Transfer" as an advanced feature: the host should be able to hand the
session to another device without ever running two authorities, after which the old host and the
other guests continue on the new host's embedded server. The session is serverless: the authority
lives in the host process together with the embedded Axum/WebSocket server (ADR 0003), the
authority state is a pure value owned by `SessionAuthority` (ADR 0004), and guests already guard
state adoption by `epoch`/`stateRevision`.

Constraints:
- never two authorities; no "split brain" window;
- the new host must obey the same binding rules (private address only, never wildcard/public);
- no new infrastructure (no rendezvous server, no broker) and no new trust in unauthenticated
  peers: the new host's invite must not be broadcast to unauthenticated clients;
- the transferred timeline must resume deterministically on every device: same position, same
  media revision, guests re-calibrate their clocks to the new host.

## Decision

1. **A four-phase message on the existing channel** (`HOST_TRANSFER`, `HostTransferMsg`):
   `propose` (host → chosen guest), `accept`/`abort` (chosen guest → host), `commit` (host →
   every guest, carrying the handed `PlaybackState` and `handoff { inviteCode, hostName }`). The
   payload is validated at decode time and by pure core helpers (`validate_host_transfer`,
   `validate_host_transfer_accept`).
2. **Freeze on propose.** The host pauses its own timeline through the ordinary intent path
   (`UserIntent::Pause`) and marks a transfer in flight; the authority is frozen, so user intents
   from any device are rejected with non-fatal `ERROR transfer_in_progress`.
3. **The target pre-starts its own server.** On accept, the guest runs
   `prepare_transfer_host_async` off the runtime loop: the same `choose_bind("auto")` policy
   (Tailscale → private LAN → loopback), ephemeral port, a fresh `ServerCtl`, and an invite token
   for the same session id. Its server is listening before the old one stops, so migration never
   waits on bind/start; connections that arrive before `COMMIT` are buffered in
   `PendingHostActivation`.
4. **Commit = hand over a value and destroy the old authority.** `SessionAuthority::
   commit_transfer_state(now)` cancels pending commands/barriers, freezes the state as `Paused`
   (`host_transfer`) at `now`, bumps the epoch (`old + 1`) and revision/sequence, and returns the
   handed state. The host broadcasts `COMMIT` to all guests (old-epoch envelope; recipients
   advance their epoch guard from the handed state), revokes all credentials, drops the authority,
   then stops its listener with `shutdown_quiet()` (no `SESSION_END`) and joins the new host with
   the handoff invite. Because the old authority issues nothing after the broadcast, there is no
   interval in which two authorities can both command.
5. **Activation on the target.** On `COMMIT` addressed to itself the target drops its guest
   client silently, creates a fresh `SessionAuthority(sessionId, epoch+1, self)`, adopts the
   handed state through `restore_after_transfer` (paused at the handed position, `mediaRevision`
   preserved, own media re-reported), and opens the **migration window**.
6. **Migration token = short-lived, audience-limited credential.** The invite carried in the
   handoff is a bearer token; the new host honours it without approval only (a) during the 60 s
   window, (b) for the `device_id`s that were participants of the old session, (c) until all of
   them joined; afterwards it is converted to an ordinary approved token for reconnects. The
   other guests migrate exactly like the old host: on `COMMIT`, after ~450 ms, leave the old
   connection and `join_async` with the handoff invite. Guests that were not participants are
   ordinary pending joins.
7. **Deterministic resume.** The new authority starts paused at the exact handed position with
   `PauseReason::HostTransfer`; the new host's clock becomes the reference and each guest resets
   its clock calibration and follower on the epoch bump (existing `on_state` epoch guard). The
   host UI prompts to press play; the first play after the transfer is an ordinary barrier +
   `SCHEDULE_PLAY` at epoch 2.
8. **Abort is always "old host stays host".** Declined, cancelled, timeout (12 s proposal, 12 s
   preparation, 20 s activation), prepare failure or validation failure clear the transfer on
   both sides and shut down any prepared server; the session continues, paused.

## Consequences

- **Positive:** no dual authority by construction; no new network surface (only the new host's
  private listener); the hand-off works on Tailscale, LAN and loopback; failure modes are
  bounded and leave the session with its original host; guests recover their calibration from
  the existing epoch guard.
- **Negative / residual risk:** the migration token is a bearer credential inside the handoff
  invite (mitigated by the expected-device list, the 60 s window and the 12 h TTL; the invite
  only travels over already-authenticated session connections). The new host must be able to bind
  a private address on its side; if not, the transfer aborts with `prepare_failed`. A host that
  crashes without transferring still cannot hand over — Hybrid Sync remains the fallback. Only one
  target at a time; there is no voting or automatic election.
- **Related fix found while validating:** the deck position in session modes is derived from the
  timeline prediction in the state snapshot; the runtime now re-emits the state snapshot at about
  4 Hz in host/guest/manual-sync modes even when `core.dirty` is not set, so the host's deck
  advances during plain playback (previously only state broadcasts to guests updated the UI).

## Alternatives considered

- **"New host joins as a second host and clients switch"**: rejected — creates a dual-authority
  window and needs a rendezvous mechanism to tell guests where the new host is.
- **Old host acts as proxy for the new host**: rejected — keeps the old device as a dependency and
  contradicts the goal (hand the role over).
- **Broadcasting a long-lived invite**: rejected — anyone holding it could join later; hence the
  short migration window limited to the expected device ids.
- **Automatic failover when the host vanishes**: rejected — needs replication/consensus; Hybrid
  Sync covers the offline continuation case instead.

# ADR 0004 — One reactive runtime loop owning all mutable state

**Status:** Accepted · **Date:** 2026-12-20

## Context

The desktop app combines several asynchronous producers:
- Tauri IPC commands from the webview (user actions),
- the libmpv actor thread (`EngineEvent`s: Loaded, PhaseChanged, Buffering, EOF, FileError…),
- background workers (full-file BLAKE3 hash, URL probe),
- the embedded Axum server task (host mode) and the WebSocket client task (guest mode),
- OS integrations (file-picker results, drag & drop, CLI/second-instance open requests),
- timers: scheduled commands with absolute host-time deadlines, countdowns, clock probes,
  telemetry at 1 Hz, state broadcasts, reconnects, invite rotation.

Host, guest, manual and solo modes must share the same sync core and produce a consistent,
rapidly updated snapshot for the UI. Naively sharing `Arc<Mutex<…>>` across all of these tasks
invites lock-ordering deadlocks, torn state (e.g. a command applied to the player while the
session was reset), and "feedback loops" where a player event caused by our own seek is mistaken
for a user action.

## Decision

1. **A single Tokio task (`src-tauri/src/runtime/mod.rs::run_loop`) is the only writer of the
   application state.** All mutable state lives in `CoreState` inside `Mutex` fields of `Inner`
   (`src-tauri/src/state.rs`), which the loop locks for the duration of one event/tick.
2. **Every producer communicates with the loop through one mpsc channel of `RuntimeEvent`:**

   ```rust
   enum RuntimeEvent {
       Engine(EngineEvent), ClientAction(String),
       HashDone { source, result },
       Server { generation: u64, event: ServerEvent },
       Client { generation: u64, event: ClientEvent },
       OpenSources { sources: Vec<String>, autoplay: bool },
       Probed { items, autoplay, replace_playlist },
       SavedNotice(..),
   }
   ```

   `generation` numbers are bumped whenever a host server or guest client is started/stopped, and
   stale events are dropped, so a late message from a previous session can never mutate a new one.
3. **The loop wakes on the next event or at a deadline**: `tokio::select!` between `recv()` and a
   `sleep` computed as `min(40 ms, follower.next_deadline() — now)`. Scheduled commands are not
   "sleep until due then act" per command; the loop always ticks, and the tick applies anything
   that is due at the current monotonic/host time. This keeps timing deterministic and testable.
4. **Ticks are ordered:** handle the event → run the active mode tick (`tick_solo`, `tick_manual`,
   `tick_host`, `tick_guest`) → mirror player commands to libmpv → update derived diagnostics →
   emit snapshots (`app://state` at ≤ 4 Hz, `app://player` at ≤ 10 Hz, only when dirty or changed).
5. **User intent is separate from player state.** UI actions become `UserIntent`s routed through
   `intents.rs` (solo/manual: applied locally; host: `SessionAuthority::handle_intent`; guest:
   permission check + `USER_INTENT` message). Engine `PhaseChanged` events only feed the FSM and the
   authority's observation of reality; they never generate intents. This prevents feedback loops.
6. **Pure logic stays in `crates/cinema-core`** (`SessionAuthority`, `SyncEngine`/follower,
   `TimeContract`, FSMs, clock sync, drift controller) with no async or platform dependencies, so
   it can be simulated deterministically (`crates/cinema-core/tests/simulation.rs`). The runtime is
   a thin glue layer that feeds events into that logic and executes the resulting `PlayerCommand`s
   and effects.
7. **Blocking or slow work never runs on the loop:** mpv calls go through the engine actor thread,
   hashing/probing run on `tauri::async_runtime::spawn`, network I/O runs inside the server/client
   tasks, and Tailscale CLI calls run in async commands. The loop only enqueues.

## Consequences

- **Positive:** no data races or lock-order deadlocks by construction; every state transition is
  explicit and logged; modes share one code path; the UI always renders one coherent snapshot;
  tests of the domain are fast and deterministic; the tick granularity guarantees scheduled
  play/seek execution within a few milliseconds of the absolute deadline.
- **Negative:** a single hot mutex — mitigated by keeping ticks cheap (no I/O or await while
  holding the lock; commands are queued to channels) and by rate-limiting snapshot emission.
  The loop can be a bottleneck only if an engine call blocks; all engine calls are non-blocking
  command writes (`mpv_set_property`, `mpv_command_async`).
- **Discipline required:** new features must be added as `RuntimeEvent`s + handlers or pure core
  functions rather than new shared state.

## Alternatives considered

- **Actor per subsystem with locks around shared state:** rejected — harder to keep consistent
  ordering between authority, player and transport; risk of nested lock acquisition.
- **`tokio::sync::Mutex` everywhere with independent tasks mutating state:** rejected — async lock
  ordering issues and "who wins" races on session resets.
- **Event-sourced log with reducers:** attractive for replay, but heavier than needed for a
  two-device session; the pure core + snapshot model already gives deterministic testability.

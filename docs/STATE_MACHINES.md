# Baham Bin — Session State Machines

Status: describes the code as implemented. All transition tables are copied from
`crates/cinema-core/src/statemachine.rs`; runtime derivation logic is in
`src-tauri/src/runtime/*.rs`.

## 0. Overview

Baham Bin has several distinct state models that are easy to confuse:

| Model | Type | Defined in | Meaning |
|---|---|---|---|
| **Application mode** | `Mode` enum (`Solo`, `ManualSync`, `Host`, `Guest`) | `src-tauri/src/types.rs:150-157` | Which subsystem drives playback. Not a state machine per se (changed only by start/stop/join/leave). |
| **Session phase** | `SessionPhase` + `SessionFsm` (17 states) | `crates/cinema-core/src/statemachine.rs:7-135` | UI-level lifecycle of a networked or manual session. The runtime *derives* a target phase from real state and pushes it through `SessionFsm`. |
| **Authoritative playback phase** | `PlaybackPhase` inside `PlaybackState` | `crates/cinema-core/src/state.rs:20-29` | Phase of the host's timeline. Not a guarded FSM; it is a field set by the authority, evaluated at time `t` by `phase_at(t)`. |
| **Player phase** | `PlayerPhase` + `PlayerFsm` (9 states) | `crates/cinema-core/src/statemachine.rs:137-228` | Phase of the local libmpv engine, derived from raw mpv properties. |
| **Manual-sync state** | `ManualState` (`Idle`, `Armed`, `Missed`, `Running`, `Suspended`, `Finished`) | `src-tauri/src/types.rs:159-168` | Lifecycle of an offline `TimeContract` (Manual Time Sync). |
| **Buffer hint** | `BufferHint` (`Healthy`, `Low`, `Critical`) | `crates/cinema-media/src/buffer.rs:35-41` | Per-sample classification by `BufferManager`; not a stored state. |

```mermaid
flowchart LR
    Mode --> Solo["Solo: PlayerFsm only"]
    Mode --> Manual["ManualSync: ManualState + derived SessionPhase + PlayerFsm"]
    Mode --> Host["Host: SessionAuthority PlaybackPhase + derived SessionPhase + PlayerFsm"]
    Mode --> Guest["Guest: authoritative PlaybackState (remote) + derived SessionPhase + PlayerFsm"]
```

---

## 1. Session state machine (`SessionFsm`)

### 1.1 States

`SessionPhase`, `statemachine.rs:7-27`. Serialized in SCREAMING_SNAKE_CASE (`as_str` is the
same). `is_active()` is true for every state except `Idle`, `Ended`, `Disconnected`
(`statemachine.rs:52-55`).

| State | Intended meaning (per `phase_text` in `src-tauri/src/runtime/snapshot.rs:49-69`) |
|---|---|
| `Idle` | No session (Solo, or a freshly reset FSM) |
| `Connecting` | Guest is connecting / connected but not yet authenticated |
| `Authenticating` | Waiting for host approval / re-authenticating |
| `ClockCalibration` | Guest's shared-clock estimator is collecting samples |
| `MediaMatching` | Guest is matching its local media against the session media |
| `Preparing` | Device(s) preparing for a barrier / `PREPARE` received |
| `WaitingForPartner` | Waiting for the other device (e.g. no media yet, buffering wait) |
| `Ready` | Armed and ready (manual sync before the start instant; host ready) |
| `Countdown` | Scheduled command pending, or manual start within 10 s |
| `Synchronized` | Playing/paused in sync (or host session idle with media) |
| `Resyncing` | Offline/manual drift correction is active |
| `Reconnecting` | Guest transport lost, reconnecting |
| `Degraded` | Guest has not received a snapshot from the host for > 6 s |
| `ManualFallback` | Manual sync suspended because the user took manual control |
| `Disconnected` | Defined; never set by the current runtime |
| `Ended` | Playback/session ended (host FSM; manual EOF if the transition is legal) |
| `Error` | Manual contract missed its start; playback error context |

### 1.2 Transition table (`session_transitions`, `statemachine.rs:61-81`)

| From | Allowed targets |
|---|---|
| `Idle` | `Connecting`, `WaitingForPartner`, `Ended` |
| `Connecting` | `Authenticating`, `Reconnecting`, `Disconnected`, `Error`, `Ended` |
| `Authenticating` | `ClockCalibration`, `MediaMatching`, `Reconnecting`, `Disconnected`, `Error`, `Ended` |
| `ClockCalibration` | `MediaMatching`, `Preparing`, `WaitingForPartner`, `Ready`, `Synchronized`, `Reconnecting`, `Disconnected`, `Error`, `Ended` |
| `MediaMatching` | `Preparing`, `WaitingForPartner`, `Ready`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Preparing` | `Ready`, `WaitingForPartner`, `Countdown`, `Synchronized`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `WaitingForPartner` | `Preparing`, `Ready`, `Countdown`, `Synchronized`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Ready` | `Preparing`, `Countdown`, `Synchronized`, `WaitingForPartner`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Countdown` | `Synchronized`, `Ready`, `Preparing`, `WaitingForPartner`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Synchronized` | `Countdown`, `Preparing`, `WaitingForPartner`, `Ready`, `Resyncing`, `Degraded`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Resyncing` | `Synchronized`, `Countdown`, `WaitingForPartner`, `Degraded`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Reconnecting` | `Authenticating`, `ClockCalibration`, `MediaMatching`, `Preparing`, `Synchronized`, `Degraded`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `Degraded` | `Synchronized`, `Resyncing`, `Countdown`, `Reconnecting`, `Disconnected`, `ManualFallback`, `Error`, `Ended` |
| `ManualFallback` | `Synchronized`, `Reconnecting`, `Preparing`, `Countdown`, `Disconnected`, `Error`, `Ended` |
| `Disconnected` | `Reconnecting`, `Idle`, `Ended`, `ManualFallback`, `Error` |
| `Ended` | `Idle`, `Connecting` |
| `Error` | `Idle`, `Connecting`, `Ended` |

Notes on the table:

- Every state can reach `Idle` and `Ended` (covered by the unit test
  `every_phase_has_a_path_back_to_idle_or_ended`, `statemachine.rs:258-285`).
- There is **no transition into `Disconnected`** from the runtime; it is reachable only through
  the table (e.g. `Connecting → Disconnected`), and nothing sets it.
- `Idle` can only go to `Connecting`, `WaitingForPartner` or `Ended`. Several runtime targets
  are therefore **not legal from `Idle`**: `Synchronized`, `Preparing`, `Countdown`, `Ready`
  (see §3 and §8).

### 1.3 Diagram

Compact view (universal edges to `Reconnecting`, `Disconnected`, `Error`, `Ended` and — where
listed — `ManualFallback` are omitted for readability; the table above is authoritative).

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Connecting
    Idle --> WaitingForPartner
    Idle --> Ended
    Connecting --> Authenticating
    Connecting --> Reconnecting
    Authenticating --> ClockCalibration
    Authenticating --> MediaMatching
    Authenticating --> Reconnecting
    ClockCalibration --> MediaMatching
    ClockCalibration --> Preparing
    ClockCalibration --> WaitingForPartner
    ClockCalibration --> Ready
    ClockCalibration --> Synchronized
    MediaMatching --> Preparing
    MediaMatching --> WaitingForPartner
    MediaMatching --> Ready
    MediaMatching --> ManualFallback
    Preparing --> Ready
    Preparing --> WaitingForPartner
    Preparing --> Countdown
    Preparing --> Synchronized
    WaitingForPartner --> Preparing
    WaitingForPartner --> Ready
    WaitingForPartner --> Countdown
    WaitingForPartner --> Synchronized
    Ready --> Preparing
    Ready --> Countdown
    Ready --> Synchronized
    Ready --> WaitingForPartner
    Countdown --> Synchronized
    Countdown --> Ready
    Countdown --> Preparing
    Countdown --> WaitingForPartner
    Countdown --> ManualFallback
    Synchronized --> Countdown
    Synchronized --> Preparing
    Synchronized --> WaitingForPartner
    Synchronized --> Ready
    Synchronized --> Resyncing
    Synchronized --> Degraded
    Synchronized --> ManualFallback
    Resyncing --> Synchronized
    Resyncing --> Countdown
    Resyncing --> WaitingForPartner
    Resyncing --> Degraded
    Resyncing --> ManualFallback
    Degraded --> Synchronized
    Degraded --> Resyncing
    Degraded --> Countdown
    Degraded --> ManualFallback
    ManualFallback --> Synchronized
    ManualFallback --> Preparing
    ManualFallback --> Countdown
    ManualFallback --> Reconnecting
    Reconnecting --> Authenticating
    Reconnecting --> ClockCalibration
    Reconnecting --> MediaMatching
    Reconnecting --> Preparing
    Reconnecting --> Synchronized
    Reconnecting --> Degraded
    Reconnecting --> ManualFallback
    Disconnected --> Reconnecting
    Disconnected --> Idle
    Disconnected --> ManualFallback
    Ended --> Idle
    Ended --> Connecting
    Error --> Idle
    Error --> Connecting
    Error --> Ended

    note right of Idle
        Omitted edges (see the table):
        - to Ended: every state except Idle and Ended
        - to Disconnected: every state except Disconnected, Idle, Ended, Error
        - to Reconnecting: every state except Idle, Ended, Error
        - to Error: every state except Idle, Ended, Error
        - to ManualFallback: MediaMatching, Preparing, WaitingForPartner, Ready,
          Countdown, Synchronized, Resyncing, Reconnecting, Degraded, Disconnected
    end note
```

### 1.4 `SessionFsm` behaviour (`statemachine.rs:94-129`)

- `new()` starts at `Idle`.
- `try_transition(to)` validates against the table; on success records the edge in `history`
  (a `Vec` trimmed to the latest 64 edges) and returns `Ok(())`; on failure returns
  `TransitionError { from, to }` and leaves the phase unchanged.
- `set(to)` = `let _ = self.try_transition(to)` — **silently ignores illegal transitions**.
- The runtime helper `set_session_phase(core, phase)` (`src-tauri/src/runtime/mod.rs:260-265`)
  calls `session_fsm.set(phase)` only when the phase differs, and marks the UI dirty. It has no
  fallback path for rejected transitions; if the table does not allow the derived target, the
  FSM simply stays where it is.

---

## 2. Events driving the session phase (by mode)

| Mode | Where the target phase comes from | Calls |
|---|---|---|
| Solo | Nothing sets it. `reset_for_solo()` installs a fresh `SessionFsm::new()` = `Idle` (`state.rs:418-434`). | – |
| Host | `tick_host` every 40 ms from authoritative state + barrier + media presence (`host.rs:942-963`); initial `Synchronized` at start (`host.rs:252`) | `set_session_phase` |
| Guest | transport events (`Connected`, `Disconnected`, `Reconnecting`), `AUTH_RESULT`, `PREPARE` (`guest.rs:142, 204-206, 226, 246, 375, 392, 582`) and `tick_guest` every 40 ms (`guest.rs:772-819`) | `set_session_phase` |
| ManualSync | `arm_contract` (`manual.rs:159-173`), `join_late` (`235`), `tick_manual` (`394-430`), `handle_clock_jump` (state only), `suspend_manual_if_needed` (`intents.rs:58`); cancel sets `Idle` directly (`manual.rs:195, 207`) | `set_session_phase` / `session_fsm.set` |

Events that cause the transitions (from `tick` in `runtime/mod.rs:112-204`, which runs after
every runtime event and at least every 40 ms):

| Event | Effect on session phase |
|---|---|
| Guest WS connected (first time) | `Connecting` |
| Guest WS connected (reconnect) | `Authenticating` |
| Guest `AUTH_RESULT` accepted | `ClockCalibration` (plus clock/follower reset) |
| Guest `AUTH_RESULT` pending | `Authenticating` |
| Guest `AUTH_RESULT` rejected | guest is torn down (`end_guest` → `reset_for_solo` → `Idle`) |
| Guest transport lost, retrying | `Reconnecting` |
| Guest `PREPARE` received | `Preparing` (immediately) |
| Host session started | `Synchronized` (attempted from `Idle`) |
| Host/guest authority state changes | next tick recomputes target (§3) |
| Manual contract armed / rescheduled / updated | `Ready` (or `Synchronized` if late, `Error` if missed) |
| Manual start instant reached with player ready | `Synchronized` |
| Manual start instant reached while player not ready | `Error` (state `Missed`) |
| Manual drift correction active / inactive | `Resyncing` / `Synchronized` |
| Manual user takes playback control | `ManualFallback` (state `Suspended`) |
| Manual contract cancelled | `Idle` |
| Host session stopped / guest leaves / guest ended | FSM replaced by fresh `Idle` (`reset_for_solo`) |

---

## 3. How the runtime derives the session phase

### 3.1 Host (`tick_host`, `host.rs:942-963`)

Inputs: `stable` (host monotonic-derived time), authoritative `PlaybackState`,
`authority.barrier_prep_id()`, and whether the authority has session media.

```mermaid
flowchart TD
    A[tick_host] --> B{authority.media is Some?}
    B -- no --> I[Idle]
    B -- yes --> C{state.is_pending_at stable?}
    C -- yes --> CD[Countdown]
    C -- no --> D{barrier open?}
    D -- yes --> P[Preparing]
    D -- no --> E{state.phase_at stable}
    E -- Playing / Paused --> S[Synchronized]
    E -- Buffering --> W[WaitingForPartner]
    E -- Preparing --> P
    E -- Idle --> I
    E -- Ended --> EN[Ended]
```

Additionally `start_host_async` attempts `Synchronized` once right after creating the host
runtime (`host.rs:252`).

### 3.2 Guest (`tick_guest`, `guest.rs:772-819`)

Only runs while `connected && auth_accepted`; `tick_guest` returns immediately otherwise, so
phases set by transport events (`Connecting`, `Authenticating`, `Reconnecting`) persist until
authentication succeeds.

```mermaid
flowchart TD
    A[tick_guest] --> B{reconnecting or !connected?}
    B -- yes --> R[Reconnecting]
    B -- no --> C{shared_clock calibrated?}
    C -- no --> CC[ClockCalibration]
    C -- yes --> D{guest.state is Some?}
    D -- no --> W0[WaitingForPartner]
    D -- yes --> E{snapshot stale: host_now - last_snapshot_host_ms > 6000?}
    E -- yes --> DG[Degraded]
    E -- no --> F{state.phase_at host_now}
    F -- Idle --> G{media_revision == 0 or no host_media?}
    G -- yes --> MM[MediaMatching]
    G -- no --> WP[WaitingForPartner]
    F -- Paused --> H{pending scheduled and pending at host_now?}
    H -- yes --> CD[Countdown]
    H -- no --> J{pending_prep is Some?}
    J -- yes --> PR[Preparing]
    J -- no --> K{media_revision > 0, no match_result, and local loaded revision != media_revision?}
    K -- yes --> MM
    K -- no --> SY[Synchronized]
    F -- Playing --> L{pending_prep is Some?}
    L -- yes --> PR
    L -- no --> SY
    F -- Buffering --> WP
    F -- Preparing --> PR
    F -- Ended --> EN[Ended]
```

The `pending_prep` flag is set when `PREPARE` arrives (`guest.rs:562-584`) and cleared when
`CANCEL` arrives, when a snapshot with a scheduled command arrives (`guest.rs:433-436`), when a
barrier-completing snapshot is adopted, or 1.5 s after the preparation deadline passed.

### 3.3 Manual Time Sync (`ManualState` + derived session phase)

`ManualState` transitions (implemented procedurally in `src-tauri/src/runtime/manual.rs`,
`intents.rs`, `runtime/mod.rs`):

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Armed: arm_contract, now < startAtUtc (make_card / apply_card / reschedule / update)
    Idle --> Running: arm_contract with start_late (apply_card 0..2 s late)
    Idle --> Missed: arm_contract with start passed and not start_late
    Armed --> Running: tick_manual, startAtUtc reached and player ready
    Armed --> Running: handle_clock_jump, late <= 2.5 s and player ready
    Armed --> Missed: tick_manual, startAtUtc reached but player not ready
    Armed --> Missed: handle_clock_jump, start passed by more than 2.5 s or not ready
    Missed --> Running: join_late
    Running --> Suspended: playback intent / seek / step-frame from the user
    Suspended --> Running: resume_contract (manual_resume)
    Running --> Finished: engine EOF (handle_eof)
    Armed --> Armed: reschedule / update_contract (re-arm)
    Missed --> Armed: reschedule / update_contract (re-arm)
    Running --> Idle: cancel
    Suspended --> Idle: cancel
    Armed --> Idle: cancel
    Missed --> Idle: cancel
    Finished --> Idle: cancel
```

`arm_contract` (`manual.rs:125-175`) sets the state from the clock:

- `now < startAtUtc` → `Armed`
- `now >= startAtUtc && startLate` (only when `apply_card` is 0–2 000 ms late) → `Running`
- otherwise → `Missed`

`tick_manual` (`manual.rs:339-433`) recomputes player readiness from the engine every tick
(`prep_ready`, `prep_detail`), parks the player at the contract position while `Armed`, and
sets the session phase:

| `ManualState` | Condition | Session phase target |
|---|---|---|
| `Armed` | `remaining > 10 000 ms` | `Ready` |
| `Armed` | `0 < remaining <= 10 000 ms` | `Countdown` |
| `Armed` → `Running` | `remaining <= 0` and player ready | `Synchronized` |
| `Armed` → `Missed` | `remaining <= 0` and player not ready | `Error` |
| `Missed` | – | `Error` |
| `Suspended` | – | (unchanged; was `ManualFallback` when suspended) |
| `Running` | follower `rate_correction` ≈ 0 | `Synchronized` |
| `Running` | follower `rate_correction` ≠ 0 (soft correction or hard-resync in progress) | `Resyncing` |
| `Idle`, `Finished` | – | (unchanged; `Finished` does not set a phase itself) |

Other entry points:

- `arm_contract` sets `Ready` (Armed), `Synchronized` (Running) or `Error` (Missed).
- `join_late` sets `Synchronized`.
- `suspend_manual_if_needed` (`intents.rs:50-61`) moves `Armed|Running → Suspended` and sets
  `ManualFallback`.
- `cancel` / `cancel_silent` set `Idle` directly.
- `handle_eof` in ManualSync (`runtime/mod.rs:452-460`) sets `Finished` and tries
  `Ended` on the FSM.

System clock jump handling (`manual.rs:299-337`): `tick` polls the wall clock
(`ClockManager::poll_wall`, threshold 1 500 ms, `clock.rs:13`) and on a jump calls
`handle_clock_jump`. In `Armed`, the remaining time is re-evaluated against the new wall clock
(→ `Running` if late ≤ 2.5 s and ready, else `Missed`). In `Running`, the offline follower sees
the jump as drift and corrects via soft/hard correction. Networked modes are unaffected because
host time is monotonic-derived.

---

## 4. Authoritative playback phase (`PlaybackPhase`)

`state.rs:20-29`: `Idle`, `Preparing`, `Playing`, `Paused`, `Buffering`, `Ended`.

It is stored in `PlaybackState.phase` and is not validated as an FSM; the authority assigns it
directly. It is read through `PlaybackState::phase_at(t)` (`state.rs:236-258`):

| Stored `phase` | While a scheduled transition is pending (`is_pending_at(t)`) | After it settles |
|---|---|---|
| any | `interim_phase` if set, else `Paused` | – |
| `Idle`, `Preparing`, `Ended` | – | same as stored |
| `Buffering` | – | `Playing` if `current.playing && t >= current.startHostMs`, else `Buffering` |
| `Playing` | – | `Playing` if `current.playing`, else `Paused` |
| `Paused` | – | `Paused` |

Assignments by `SessionAuthority` (`crates/cinema-core/src/session.rs`):

| Operation | `phase` set | Other state |
|---|---|---|
| `set_media` | `Paused` | position 0, rate 1, `pauseReason: MediaLoading`, media/revision bump |
| `start_barrier` | `Preparing` | frozen at target, `scheduled = None`, buffering/pause cleared |
| `finish_barrier` | `Playing` if resulting segment plays, else `Paused` | `commit_scheduled` (scheduled set until `executeAt`) |
| `fail_barrier` | `Paused` | position = barrier target, `pauseReason: BarrierFailed`, `scheduled = None` |
| `intent_pause` / `intermission` | `Paused` | `freeze_paused`, immediate `SCHEDULE_PAUSE`, `pauseReason: User/Intermission` |
| `handle_ended` | `Ended` | frozen at end position, immediate `SCHEDULE_PAUSE` reason `ended` |
| `handle_buffering_started` (Strict) | `Buffering` | freeze at position, `buffering` info, `waitingFor` |
| `start_resume_after_buffering` | `Preparing` with `interim_phase = Buffering` | resume barrier; `buffering` info kept for the UI |
| `commit_immediate_command` | `Paused` for Pause, else `Playing`/`Paused` from the resulting segment | `commit_scheduled` |
| `end_session` | `Idle` | reset timeline, `ended = true` |

Effect map of `CommandAction` on the resulting segment (`CommandAction::playing_after`,
`state.rs:72-79`, and `resulting_segment`, `session.rs:1129-1143`): `Play`/`Resume` keep
playing; `Pause` stops; `Seek`/`SetRate` preserve `was_playing`; `LoadMedia` stops.

---

## 5. Player state machine (`PlayerFsm`)

### 5.1 States

`PlayerPhase`, `statemachine.rs:137-170` (serialized `snake_case`):
`Empty`, `Loading`, `Ready`, `Playing`, `Paused`, `Buffering`, `Seeking`, `Ended`, `Error`.
`is_actively_playing()` is true only for `Playing`.

### 5.2 Transition table (`player_transitions`, `statemachine.rs:174-186`)

| From | Allowed targets |
|---|---|
| `Empty` | `Loading`, `Error` |
| `Loading` | `Ready`, `Playing`, `Paused`, `Buffering`, `Seeking`, `Ended`, `Error`, `Empty` |
| `Ready` | `Playing`, `Paused`, `Seeking`, `Loading`, `Ended`, `Error`, `Empty` |
| `Playing` | `Paused`, `Buffering`, `Seeking`, `Ended`, `Ready`, `Loading`, `Error`, `Empty` |
| `Paused` | `Playing`, `Seeking`, `Buffering`, `Ready`, `Loading`, `Ended`, `Error`, `Empty` |
| `Buffering` | `Playing`, `Paused`, `Seeking`, `Ended`, `Loading`, `Error`, `Empty` |
| `Seeking` | `Playing`, `Paused`, `Buffering`, `Ready`, `Ended`, `Loading`, `Error`, `Empty` |
| `Ended` | `Playing`, `Paused`, `Ready`, `Loading`, `Seeking`, `Empty`, `Error` |
| `Error` | `Loading`, `Empty` |

```mermaid
stateDiagram-v2
    [*] --> Empty
    Empty --> Loading
    Empty --> Error
    Loading --> Playing
    Loading --> Paused
    Loading --> Ready
    Loading --> Buffering
    Loading --> Seeking
    Loading --> Ended
    Loading --> Error
    Loading --> Empty
    Ready --> Playing
    Ready --> Paused
    Ready --> Seeking
    Playing --> Paused
    Playing --> Buffering
    Playing --> Seeking
    Playing --> Ended
    Playing --> Ready
    Paused --> Playing
    Paused --> Seeking
    Paused --> Buffering
    Paused --> Ended
    Buffering --> Playing
    Buffering --> Paused
    Buffering --> Seeking
    Buffering --> Ended
    Seeking --> Playing
    Seeking --> Paused
    Seeking --> Buffering
    Seeking --> Ended
    Ended --> Playing
    Ended --> Paused
    Ended --> Ready
    Ended --> Seeking
    Ended --> Empty
    Error --> Loading
    Error --> Empty

    note right of Ready
        Omitted edges (see the table):
        - to Empty: every state except Empty
        - to Error: every state except Error
        - to Loading: Empty, Ready, Playing, Paused, Buffering, Seeking, Ended, Error
          (all states except Loading itself)
    end note
```

`PlayerFsm` (`statemachine.rs:200-222`) starts in `Empty`; `try_transition` enforces the table;
`reset(to)` forces a phase (hard reset).

### 5.3 How the player phase is produced

1. **Engine derivation** — `recompute_phase` (`crates/cinema-media/src/mpv.rs:1239-1268`) runs
   after every observed mpv property change:

   ```text
   if !loaded && !loading:
       error set                      -> Error
       else eof_reached && duration && !idle -> Ended
       else                           -> Empty
   else if error set                  -> Error
   else if loading && !loaded         -> Loading
   else if eof_reached                -> Ended
   else if buffering || seeking:
       seeking && !buffering          -> Seeking
       else                           -> Buffering
   else if paused:
       position <= 0.5ms && !vo_configured && network -> Loading
       else                           -> Paused
   else                               -> Playing
   ```

   `Ready` is defined in the enum/table but `recompute_phase` never produces it; the runtime
   treats it as a steady state (`engine.rs:323`, `guest.rs:692`, `host.rs:990`).
2. **Engine events** — `EngineEvent::PhaseChanged(phase)` is forwarded to the runtime
   (`runtime/mod.rs:303-308`); `BufferingStarted`/`BufferingEnded` are derived from mpv's
   `paused-for-cache` flag flipping (`mpv.rs:1214-1222`); `FileError` sets `Error`.
   (Note: `recompute_phase` sends `PhaseChanged` directly *and* `on_property` pushes another
   `PhaseChanged` when the phase changed, so each change is delivered twice; the runtime's
   sync is idempotent, see below.)
3. **Runtime tracking** — `sync_player_fsm(core, phase)` (`runtime/mod.rs:231-257`) is called
   on engine `PhaseChanged`, on `FileError`, and every tick in Solo from the polled status.
   If the table forbids the jump it recovers: for `Playing|Paused|Buffering|Seeking|Ready` it
   forces `Loading` (reset if needed) then transitions to the target; `Loading` is reached via
   `Empty`; `Ended`/`Error` are forced with `reset`.

The player FSM is a UI/diagnostics mirror; actual player control is always issued through
`PlaybackFollower` → `PlayerCommand` (`Play { seek_to? }`, `Pause`, `Seek`, `SetRate`) →
`apply_player_commands` (`runtime/mod.rs:268-294`).

---

## 6. Buffer manager (`crates/cinema-media/src/buffer.rs`)

`BufferManager` is not a state machine with stored modes; it keeps an EWMA of the buffer level
and its slope, a current `cache-secs` target and an upshift streak, and produces a
`BufferDecision` per sample.

Inputs (`BufferSample`, `buffer.rs:43-55`): `now_ms`, `buffered_ms` (mpv
`demuxer-cache-duration`), `buffering_percent` (mpv `cache-buffering-state`), `network`,
`playing`, `stalled`. The runtime feeds it after the engine status is polled
(`runtime/mod.rs:133-155`) and applies `recommended_cache_secs` by setting mpv `cache-secs`.

Parameters (`BufferConfig::default`, `buffer.rs:21-33`):

| Parameter | Default |
|---|---|
| `low_water_ms` | 6 000 |
| `critical_water_ms` | 2 000 |
| `resume_water_ms` | 2 500 |
| `min_cache_secs` / `max_cache_secs` | 15 / 90 |
| `network_max_bytes` / `local_max_bytes` | 64 MiB / 128 MiB (limits are exposed by `max_bytes_for` but not applied by the runtime) |

Hysteresis/classification per `update` (`buffer.rs:100-177`):

```mermaid
stateDiagram-v2
    [*] --> Healthy: no buffered_ms info
    Healthy --> Critical: stalled OR buffering_percent < 99 OR level <= critical_water
    Healthy --> Low: level < low_water AND draining (playing AND slope < -50 ms/s)
    Low --> Critical: stalled OR percent < 99 OR level <= critical_water
    Low --> Healthy: level >= low_water OR not draining
    Critical --> Healthy: not stalled AND percent >= 99 AND level > critical_water
    Critical --> Low: not stalled AND percent >= 99 AND level < low_water AND draining
```

(The three hints are recomputed from the sample each call; the transitions above are the
resulting classification, not stored edges.)

Additional outputs:

- `predicted_stall` = `network && playing && !stalled && (hint == Critical || time_to_critical < 3 s)`, where `time_to_critical = (level − critical) / −slope` when slope < −1 ms/s.
- `recommended_cache_secs` (network sources only): on `Low`/`Critical`/predicted stall the target grows ×1.5 up to `max_cache_secs`; when healthy with `level > 2 × low_water` for 10 consecutive samples it shrinks ×0.85 down to `min_cache_secs`.
- `suggest_quality_downshift` = `predicted_stall && hint == Critical` (advisory only; no runtime caller acts on it).
- `ready_to_resume` = `!stalled && percent >= 99 && level >= min(resume_water, low_water)` (advisory; the session resume path uses the Ready barrier instead).

---

## 7. Session phase vs authority state during a host interaction

Sequence example — guest presses Play while the host is paused:

```mermaid
sequenceDiagram
    participant G as Guest runtime
    participant H as Host runtime
    participant A as SessionAuthority
    G->>H: USER_INTENT play (seq n)
    A->>A: start_barrier(StartPlayback): phase=Preparing, barrier required=[host, guests]
    A-->>G: PREPARE (deadline now+8s), STATE_SNAPSHOT
    A-->>H: LocalPrepare (host player pauses+seeks to target)
    G->>G: session phase → Preparing (on PREPARE)
    G-->>A: READY (prepId, mediaRevision, position)
    H-->>A: READY (host local player settled at target)
    A->>A: ReadyVerdict::Complete → finish_barrier
    A-->>G: SCHEDULE_PLAY {executeAt = now + lead + countdownMs}, STATE_SNAPSHOT{scheduled}
    A-->>H: LocalCommand (same command)
    Note over G: derived phase Countdown while state.is_pending_at(host_now)
    Note over H: derived phase Countdown while state.is_pending_at(stable)
    G->>G: at executeAt: follower emits Play
    H->>H: at executeAt: follower emits Play
    Note over G,H: after executeAt the scheduled command settles; phase → Synchronized
```

Failure paths: guest `NOT_READY` → `Cancel {prepId, reason:"not_ready: …"}`, authority →
`Paused` with `pauseReason: BarrierFailed`; timeout → same with `reason:"timeout"`; a guest
leaving → barrier may complete without it; `CANCEL` on the guest clears `pending_prep`.

---

## 8. State-machine inconsistencies observed in the code

> **Update (post-review fix):** items 2–5 below were addressed after this document was generated.
> `session_transitions` (`statemachine.rs`) now includes the runtime-derived edges (from `Idle`,
> `Connecting`, `Error`, `Degraded`, `MediaMatching`, `WaitingForPartner`, `Reconnecting`,
> `ManualFallback`, `Disconnected`), and the host's UI-facing phase is now derived from the
> authority state by `runtime::host::host_phase` (Preparing / Countdown / Synchronized /
> Resyncing / Degraded / Ready / Ended) instead of relying on `session_fsm` alone. The transition
> table in §1.2 shows the original table; treat the code as authoritative. Item 1 (silent drop of
> rejected transitions) still stands as a safety net, and items 6–7 (Disconnected never entered;
> manual Finished/Ended) are still accurate.

These are behaviours of the code as written (not design intent):

1. **Illegal derived targets are silently dropped.** `SessionFsm::set` ignores rejected
   transitions (`statemachine.rs:122-124`) and `set_session_phase` has no fallback.
2. **Host from `Idle`.** After `reset_for_solo()` the FSM is `Idle`; the host's first target is
   `Synchronized` (`host.rs:252`, and `tick_host` `table row Playing|Paused`). `Idle →
   Synchronized`, `Idle → Countdown` and `Idle → Preparing` are not in the table
   (`statemachine.rs:63`), so the host phase can remain `Idle` (the UI text for `Idle` is
   "no session") while a session is running. Only `WaitingForPartner` and `Ended` are reachable
   from `Idle` until something else happens.
3. **Guest first join with auto-approve.** `join_async` sets `Connecting`; if the very first
   `AUTH_RESULT` is `accepted` (auto-approve or an approved token without a pending step),
   `on_auth_result` targets `ClockCalibration`, which is not allowed from `Connecting`
   (`statemachine.rs:64`). If a `pending` result arrives first the FSM goes
   `Connecting → Authenticating → ClockCalibration`, which is legal.
4. **Guest can get stuck outside the calibration branch.** If the FSM is still `Connecting`
   when calibration completes, the next targets (`MediaMatching`, `WaitingForPartner`,
   `Synchronized`, …) are not reachable from `Connecting` either; a reconnect
   (`Connecting → Reconnecting`) makes them reachable.
5. **Manual `Error` is terminal in practice.** From `Error` only `Idle`, `Connecting`,
   `Ended` are allowed. After a `Missed` contract (phase `Error`), `reschedule` /
   `update_contract` re-arm to `Armed` and target `Ready`/`Countdown`, and `join_late` targets
   `Synchronized` — none are legal from `Error`, so the phase stays `Error` until the contract
   is cancelled (which resets the FSM to `Idle`).
6. **`Disconnected` is never entered** by the runtime.
7. **Guest `Finished`/`Ended`.** On EOF in ManualSync `handle_eof` performs
   `try_transition(Ended)` and ignores the error (`runtime/mod.rs:458`); the tick loop does
   not set a phase for `Finished`.

These do not affect playback correctness (the follower and the authority state are
independent of `SessionFsm`), only the phase reported to the UI and diagnostics.

### 8.1 Host transfer phases (runtime state, `SessionUi.transfer`)

Host side (`HostRuntime.transfer: Option<HostTransferOut>`):

```
(no transfer) --propose_transfer--> Proposed --accept(valid)--> Accepted --commit_transfer--> (authority dropped; host becomes guest)
                                        |--abort(declined|prepare_failed|…)--> (no transfer, still host)
                                        |--cancel_transfer--> sent Abort(cancelled) --> (no transfer, still host)
                                        |--12 s timeout--> sent Abort(timeout) --> (no transfer, still host)
```

Target guest side (`GuestRuntime.host_transfer_state: Option<GuestTransferState>`):

```
Propose(valid) --> Incoming --respond(accept)--> Preparing --TransferPrepared(ok)--> Accept sent --> waiting for Commit
                      |--respond(decline)--> Abort(declined) --> (cleared)
                      |--12 s timeout--> Abort(timeout) --> (cleared)
                      |--prepare failure/timeout--> Abort(prepare_failed) --> (cleared)
waiting for Commit --COMMIT(target==self)--> activate_transferred_host --> authority at epoch+1 (host)
```

Non-target guests (`GuestTransferState.migration: Some(MigrationTicket)`):

```
Propose (ignored, not for me)  |  Commit(newHost != self) --> Migrating --~450 ms--> client closed, reset, join_async(handoff invite) --> normal guest at epoch+1
                                                                  |--Abort--> (cleared, stay with old host)
                                                                  |--Commit(newHost == self)--> activate_transferred_host (host)
```

New host migration window (`HostRuntime.migration: Option<MigrationState>`): opened on activation
with `expected = old guests except self`, closed when every expected device joined or after 60 s
(the token is then approved for ordinary reconnects). A prepared server that never receives
`COMMIT` within 20 s is shut down. While `HostRuntime.transfer` is set the authority is frozen
(`transfer_in_progress`), and playback state is `Paused` with `PauseReason::HostTransfer` from the
propose until someone resumes it on the new host.

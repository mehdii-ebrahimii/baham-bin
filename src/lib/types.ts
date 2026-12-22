// TypeScript mirrors of the Rust DTOs (camelCase JSON). Keep in sync with src-tauri/src/types.rs.

export type Mode = 'solo' | 'manual_sync' | 'host' | 'guest';
export type ManualState = 'idle' | 'armed' | 'missed' | 'running' | 'suspended' | 'finished';
export type ControlMode = 'host_only' | 'shared' | 'request_control' | 'guest_view_only';
export type BufferingPolicy = 'strict' | 'independent';
export type Role = 'host' | 'guest';
export type PlayerPhase = 'empty' | 'loading' | 'ready' | 'playing' | 'paused' | 'buffering' | 'seeking' | 'ended' | 'error';
export type SessionPhase =
  | 'IDLE' | 'CONNECTING' | 'AUTHENTICATING' | 'CLOCK_CALIBRATION' | 'MEDIA_MATCHING' | 'PREPARING'
  | 'WAITING_FOR_PARTNER' | 'READY' | 'COUNTDOWN' | 'SYNCHRONIZED' | 'RESYNCING' | 'RECONNECTING'
  | 'DEGRADED' | 'MANUAL_FALLBACK' | 'DISCONNECTED' | 'ENDED' | 'ERROR';
export type PlaybackPhase = 'idle' | 'preparing' | 'playing' | 'paused' | 'buffering' | 'ended';

export interface Preferences {
  volume: number; muted: boolean; rate: number; hwdec: boolean;
  audioTrack: number | null; subtitleTrack: number | null; subtitlesEnabled: boolean;
  subFont: string; subSize: number; subColor: string; subBorder: number;
  subDelayMs: number; audioDelayMs: number; aspect: string | null; zoom: string;
  countdownSound: boolean; countdownDurationMs: number; manualLeadMs: number; manualSound: boolean;
  ambientMode: boolean; resumePlayback: boolean; autoNext: boolean; cinematic: boolean;
  controlMode: ControlMode; bufferingPolicy: BufferingPolicy; autoApproveGuests: boolean;
  port: number; networkCountdownMs: number;
  deadbandMs: number; softMaxMs: number; hardResyncMs: number; maxRateCorrection: number;
  manualOffsetMs: number; autoHash: boolean;
}

export interface TrackInfo {
  id: number; kind: string; title: string | null; lang: string | null; codec: string | null;
  codecDescription: string | null; selected: boolean; external: boolean; default: boolean; forced: boolean;
  channels: number | null; width: number | null; height: number | null; fps: number | null; bitrate: number | null;
}

export interface VideoInfo {
  codec: string | null; codecDescription: string | null; width: number; height: number; fps: number | null;
  bitrateBps: number | null; pixelFormat: string | null; audioCodec: string | null; audioChannels: number | null;
  container: string | null; durationMs: number | null;
}

export interface PlayerStatus {
  phase: PlayerPhase; loaded: boolean; loading: boolean; positionMs: number; durationMs: number | null;
  paused: boolean; seeking: boolean; buffering: boolean; bufferingPercent: number | null; eofReached: boolean;
  idle: boolean; voConfigured: boolean; seekable: boolean; speed: number; volume: number; muted: boolean;
  cacheDurationMs: number | null; network: boolean; tracks: TrackInfo[]; video: VideoInfo;
  hwdecRequested: string; hwdecCurrent: string | null; hwdecFailed: boolean; droppedFrames: number;
  decoderDroppedFrames: number; currentVo: string | null; title: string | null; fileFormat: string | null;
  streamName: string | null; error: string | null; lastErrorLog: string | null; inputEnabled: boolean;
}

export interface HlsVariant { name: string; bandwidthBps: number; resolution: [number, number] | null; codecs: string | null; uri: string; }

export interface MediaDescriptor {
  title: string; sourceKind: string; fileName: string | null; sizeBytes: number | null;
  durationMs: number | null; container: string | null;
  video: { codec: string; width: number; height: number; fps: number | null; bitrateBps: number | null }[];
  audio: { codec: string; channels: number | null; bitrateBps: number | null }[];
  contentHash: string | null; fingerprint: string | null;
}

export interface ProbeReport {
  reachable: boolean; status: number | null; contentType: string | null; acceptsRanges: boolean;
  seekable: boolean; isLive: boolean; kind: string; hlsVariants: HlsVariant[];
  dash: { isDynamic: boolean; durationMs: number | null; representations: { id: string; bandwidthBps: number; width: number | null; height: number | null; codecs: string | null }[] } | null;
  contentLength: number | null; finalUrlRedacted: string | null; error: string | null;
}

export interface MediaUi {
  displaySource: string; sourceKind: string; title: string; durationMs: number | null; loaded: boolean;
  network: boolean; seekable: boolean; isLive: boolean; video: VideoInfo; tracks: TrackInfo[];
  hlsVariants: HlsVariant[]; hlsBitrate: string | null; sizeBytes: number | null; fingerprint: string | null;
  contentHash: string | null; fullHashState: string; descriptor: MediaDescriptor | null;
  probe: ProbeReport | null; fromRemotePeer: boolean;
}

export interface PlaylistUi { title: string; displaySource: string; sourceKind: string; durationMs: number | null; }
export interface ResumeUi { sourceKey: string; title: string; positionMs: number; durationMs: number | null; }

export interface MediaMatchResult {
  status: 'exact' | 'equivalent' | 'probable' | 'offset_required' | 'different_cut' | 'mismatch' | 'unverified';
  score: number; durationDeltaMs: number | null; suggestedOffsetMs: number; timelineCompatible: boolean;
  warnings: string[]; reasons: string[];
}

export interface PartnerUi {
  deviceId: string; name: string; role: Role; connected: boolean; ready: boolean; mediaMatched: boolean;
  controlGranted: boolean; matchState: string; matchResult: MediaMatchResult | null; offsetMs: number;
  telemetryPositionMs: number | null; telemetryBuffering: boolean; telemetryHwdec: string | null;
  telemetryDroppedFrames: number | null; telemetryState: PlayerPhase | null; estimatedPositionMs: number | null;
  driftMs: number | null; lastSeenMs: number | null;
}

export interface BarrierUi {
  prepId: string; action: string; targetPositionMs: number; required: string[]; ready: string[]; missing: string[];
  deadlineHostMs: number; isHostReady: boolean;
}

export interface CountdownUi {
  commandId: string; action: string; executeAtHostMs: number; countdownMs: number; remainingMs: number;
  targetPositionMs: number; byName: string | null; reason: string | null; preparing: boolean;
}

export interface PendingGuestUi { connId: number; deviceId: string; deviceName: string; requestedAtMs: number; }
export interface ControlRequestUi { deviceId: string; name: string; }

export interface InviteUi {
  sessionId: string; host: string; port: number; token: string; expiresAtMs: number; code: string; text: string; addresses: string[];
}

export interface NetUi { kind: string; bindIp: string; port: number; addresses: string[]; relayHint: string | null; }

export interface ScheduledCommand {
  commandId: string; sequence: number; sessionEpoch: number; mediaRevision: number; stateRevision: number;
  action: 'play' | 'resume' | 'pause' | 'seek' | 'set_rate' | 'load_media'; targetPositionMs: number;
  playbackRate: number; executeAtHostMs: number; countdownMs: number; issuedByName: string | null; reason: string | null;
}

export interface PlaybackState {
  sessionId: string; epoch: number; mediaId: string | null; mediaRevision: number; stateRevision: number; sequence: number;
  phase: PlaybackPhase;
  current: { startHostMs: number; positionMs: number; rate: number; playing: boolean };
  previous: { startHostMs: number; positionMs: number; rate: number; playing: boolean } | null;
  interimPhase: PlaybackPhase | null; baseRate: number; scheduled: ScheduledCommand | null;
  buffering: { startedHostMs: number; deviceId: string; deviceName: string | null; positionMs: number; bufferedMs: number | null; waitingFor: string[] } | null;
  pauseReason: { reason: string; byDeviceId: string | null; byName: string | null } | null;
  durationMs: number | null; updatedBy: string | null; controlMode: ControlMode; bufferingPolicy: BufferingPolicy;
}

export interface TransferUi {
  phase: 'proposed' | 'committing' | 'incoming' | 'preparing' | 'migrating';
  newHostDeviceId: string; newHostName: string; newEpoch: number;
  remainingMs: number | null; canCancel: boolean;
}

export interface SessionUi {
  role: Role; sessionId: string; epoch: number; phase: SessionPhase; participants: PartnerUi[]; partner: PartnerUi | null;
  controlMode: ControlMode; bufferingPolicy: BufferingPolicy; state: PlaybackState | null; predictedPositionMs: number;
  baseRate: number; clockOffsetMs: number; rttMs: number; jitterMs: number; uncertaintyMs: number; clockCalibrated: boolean;
  driftMs: number | null; rateCorrection: number; effectiveRate: number;
  buffering: PlaybackState['buffering']; barrier: BarrierUi | null; countdown: CountdownUi | null;
  pendingGuests: PendingGuestUi[]; controlRequests: ControlRequestUi[]; invite: InviteUi | null; net: NetUi | null;
  connected: boolean; authAccepted: boolean; pendingApproval: boolean; reconnectAttempt: number | null; nextRetryMs: number | null;
  hostMedia: MediaDescriptor | null; mediaRequired: boolean; matchResult: MediaMatchResult | null; localMediaMatched: boolean | null;
  mediaRevision: number; degraded: boolean; manualFallbackAvailable: boolean; lastError: string | null; statusLine: string | null;
  transfer: TransferUi | null;
}

export interface TimeContract { title: string; positionMs: number; startAtUtcMs: number; rate: number; durationMs: number | null; }

export interface ManualUi {
  state: ManualState; contract: TimeContract | null; startAtUtcMs: number | null; positionMs: number | null; rate: number;
  remainingMs: number; prepReady: boolean; prepDetail: string; expectedPositionMs: number | null; driftMs: number | null;
  rateCorrection: number; suspendedReason: string | null; clockJumpWarning: string | null; lateByMs: number;
}

export interface EngineUi { available: boolean; error: string | null; libraryPath: string | null; }

export interface TailscaleDevice { key: string; name: string; dnsName: string | null; os: string | null; online: boolean; active: boolean; relay: string | null; isSelf: boolean; }
export interface TailscaleStatus {
  state: 'not_installed' | 'not_running' | 'needs_login' | 'running' | 'unknown' | null;
  installed: boolean; backendState: string; selfIp: string | null; selfDnsName: string | null;
  magicDnsSuffix: string | null; devices: TailscaleDevice[]; error: string | null;
  /** Optional human hint; the snapshot exposes it via NetworkUi.hint / app.net?.hint. */
  hint?: string;
}
export interface LocalInterface { name: string; ip: string; isTailscale: boolean; isLoopback: boolean; isPrivateLan: boolean; }
export interface NetworkUi { tailscale: TailscaleStatus; interfaces: LocalInterface[]; lan: LocalInterface[]; tailscaleIp: string | null; hint: string; }

/** Progress of the in-app Tailscale installer / login flow (event `app://tailscale-install`). */
export interface TsInstallUi {
  phase: 'idle' | 'preparing' | 'metadata' | 'downloading' | 'verifying' | 'installing' | 'configuring' | 'done' | 'login' | 'connected' | 'error' | string;
  active: boolean;
  detail: string;
  error: string | null;
  downloadPercent: number;
  downloadedBytes: number;
  totalBytes: number;
  installPercent: number;
  source: 'official' | 'mirror' | 'custom' | string | null;
  version: string | null;
  loginUrl: string | null;
}

export interface AppSnapshot {
  nowMs: number; appVersion: string; deviceId: string; deviceName: string; mode: Mode; sessionPhase: SessionPhase;
  playerPhase: PlayerPhase; engine: EngineUi; media: MediaUi | null; playlist: PlaylistUi[]; playlistIndex: number;
  playlistName: string | null; session: SessionUi | null; manual: ManualUi; prefs: Preferences; resume: ResumeUi | null;
  isFavorite: boolean; fullscreen: boolean; miniPlayer: boolean; ambientMode: boolean; historyCount: number;
  bookmarksCount: number; playbackState: PlaybackState | null; predictedPositionMs: number; baseRate: number;
  tailscale: TailscaleStatus; interfaces: LocalInterface[]; lastError: string | null;
}

export interface PlayerUi {
  status: PlayerStatus | null; engineAvailable: boolean; engineError: string | null; mode: Mode;
  targetPositionMs: number | null; driftMs: number | null; rateCorrection: number; expectedRate: number | null;
  ambientRgb: [number, number, number] | null; bufferHint: string; predictedStall: boolean;
  partnerPositionMs: number | null; fullscreen: boolean;
}

export interface NoticeUi { id: number; kind: 'info' | 'success' | 'warning' | 'error' | string; code: string; message: string; atMs: number; }
export interface ReactionUi { kind: string; fromName: string | null; atMs: number; _localId?: number; }
export interface ChatUi { text: string; fromName: string | null; fromDeviceId: string | null; atMs: number; }
export interface UiCommand { command: string; }

export interface HistoryEntry {
  source: string; title: string; sourceKind: string; durationMs: number | null; positionMs: number;
  playbackRate: number; updatedAtMs: number; finished: boolean; resolution: string | null; codec: string | null;
}
export interface Playlist { id: number; name: string; createdAtMs: number; updatedAtMs: number; itemCount: number; }
export interface Bookmark { id: number; source: string; title: string; positionMs: number; note: string | null; createdAtMs: number; }
export interface SessionRecord {
  id: number | null; sessionId: string; role: string; peerName: string | null; mediaTitle: string | null;
  startedAtMs: number; endedAtMs: number | null; mode: string; summary: string | null;
}
export interface LibraryUi { history: HistoryEntry[]; playlists: Playlist[]; bookmarks: Bookmark[]; favorites: string[]; sessions: SessionRecord[]; }
export interface Bootstrap { snapshot: AppSnapshot; player: PlayerUi; library: LibraryUi; }
export interface SyncCardResult { code: string; text: string; contract: TimeContract; }
export interface ParsedInvite { sessionId: string; host: string; port: number; token: string; }

export interface ChartPoint { tMs: number; valueMs: number; }
export interface MetricsSummary {
  samples: number; driftP50Ms: number | null; driftP95Ms: number | null; driftP99Ms: number | null;
  driftMeanMs: number | null; driftMaxAbsMs: number | null; rttP50Ms: number | null; rttP95Ms: number | null; jitterLastMs: number | null;
}
export interface PartnerEstimateUi {
  deviceId: string; name: string; positionMs: number; driftMs: number; buffering: boolean;
  bufferedMs: number | null; hwdec: string | null; droppedFrames: number;
}
export interface PingResult { reachable: boolean; route: string | null; relay: string | null; rttMs: number | null; summary: string; }
export interface NetcheckSummary {
  udp: boolean | null; mappingVaries: boolean | null; preferredDerp: string | null; latencyMs: number | null; summary: string;
}
export interface DiagnosticsSnapshot {
  nowMs: number; mode: Mode; sessionPhase: SessionPhase; playerPhase: PlayerPhase; connectionStatus: string;
  route: string | null; peer: string | null; endpoint: string | null; rttMs: number | null; jitterMs: number | null;
  clockOffsetMs: number | null; clockUncertaintyMs: number | null; clockSamples: number; clockCalibrated: boolean;
  localPositionMs: number; targetPositionMs: number | null; partnerPositions: PartnerEstimateUi[]; driftMs: number | null;
  rateCorrection: number; effectiveRate: number; baseRate: number; bufferedMs: number | null; bufferHint: string;
  lastHeartbeatAgeMs: number | null; lastStateRevision: number | null; lastCommandId: string | null;
  exactlyOnContract: boolean | null; reconnectAttempts: number; droppedFrames: number; decoderDroppedFrames: number;
  hwdecRequested: string | null; hwdecCurrent: string | null; hwdecFailed: boolean; decoderVo: string | null;
  hardResyncs: number; softAdjustments: number; metrics: MetricsSummary; driftHistory: ChartPoint[]; rttHistory: ChartPoint[];
  tailscale: TailscaleStatus; lastError: string | null; notes: string[];
}

export type Intent =
  | { intent: 'play' } | { intent: 'pause' } | { intent: 'toggle_play' }
  | { intent: 'seek'; position_ms: number } | { intent: 'seek_by'; delta_ms: number }
  | { intent: 'set_rate'; rate: number } | { intent: 'request_control' } | { intent: 'release_control' }
  | { intent: 'reaction'; kind: string } | { intent: 'chat'; text: string }
  | { intent: 'ready_to_resume' } | { intent: 'intermission' };

export interface HostStartOptions {
  bindIp?: string | null; port?: number | null; controlMode?: ControlMode | null;
  bufferingPolicy?: BufferingPolicy | null; autoApprove?: boolean | null;
}
export interface JoinOptions { invite?: string | null; host?: string | null; port?: number | null; sessionId?: string | null; token?: string | null; tls?: boolean | null; }

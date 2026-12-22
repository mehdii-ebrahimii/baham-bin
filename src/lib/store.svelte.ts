// Central UI store (Svelte 5 runes). State is pushed from the Rust runtime; this store only
// holds view state, transient UI (toasts, reactions, dialogs) and wraps commands.

import { api, events, isSubtitlePath, pickVideoFiles, copyText } from './api';
import type {
  AppSnapshot, ChatUi, DiagnosticsSnapshot, LibraryUi, NetcheckSummary, NetworkUi, NoticeUi, PingResult, PlayerUi,
  SyncCardResult, TimeContract, HostStartOptions, JoinOptions, BufferingPolicy, ControlMode, Preferences, TsInstallUi,
} from './types';

export type View = 'home' | 'player' | 'diagnostics' | 'settings' | 'library';
export type SidePanel = 'none' | 'together' | 'manual' | 'playlist' | 'host_setup' | 'join_setup';
export type Sheet = 'none' | 'settings';
export type DialogKind = 'none' | 'url' | 'together' | 'host' | 'join' | 'manual' | 'shortcuts' | 'save_playlist';

const EMPTY_LIBRARY: LibraryUi = { history: [], playlists: [], bookmarks: [], favorites: [], sessions: [] };

export class AppStore {
  snapshot = $state<AppSnapshot | null>(null);
  player = $state<PlayerUi | null>(null);
  library = $state<LibraryUi>(EMPTY_LIBRARY);
  notices = $state<NoticeUi[]>([]);
  diag = $state<DiagnosticsSnapshot | null>(null);
  net = $state<NetworkUi | null>(null);
  ping = $state<{ target: string; result: PingResult | null; pending: boolean } | null>(null);
  netcheck = $state<NetcheckSummary | null>(null);
  tsInstall = $state<TsInstallUi | null>(null);
  tsInstallOpen = $state(false);

  view = $state<View>('home');
  panel = $state<SidePanel>('none');
  sheet = $state<Sheet>('none');
  dialog = $state<DialogKind>('none');
  dialogPayload = $state<Record<string, unknown>>({});
  controlsVisible = $state(true);
  ready = $state(false);
  card = $state<SyncCardResult | null>(null);
  appError = $state<string | null>(null);

  // ---- chat (networked session only) ----
  chatMessages = $state<ChatUi[]>([]);
  chatOpen = $state(false);
  chatUnread = $state(0);
  // ---- minimal together / manual dialog stages ----
  hostStarted = $state(false);
  joinSubmitted = $state(false);
  manualCode = $state<string | null>(null);

  #hideTimer: ReturnType<typeof setTimeout> | undefined;
  #noticeSeq = -1;
  #lastPendingCount = 0;
  #prevHadMedia = false;
  #lastPhase: string | undefined;

  // ---- derived getters ----
  get mode() { return this.snapshot?.mode ?? 'solo'; }
  get fullscreen() { return this.player?.fullscreen ?? this.snapshot?.fullscreen ?? false; }
  get status() { return this.player?.status ?? null; }
  get prefs() { return this.snapshot?.prefs ?? null; }
  get media() { return this.snapshot?.media ?? null; }
  get mediaLoaded() { return !!this.snapshot?.media?.loaded; }
  get session() { return this.snapshot?.session ?? null; }
  get manual() { return this.snapshot?.manual ?? null; }
  get engineOk() { return !!this.player?.engineAvailable; }
  /** Networked watch-together session is active (host or guest). */
  get inSession() { return this.mode === 'host' || this.mode === 'guest'; }
  /** A session or a manual-sync contract is active: the unified button opens the left sidebar. */
  get engaged() { return this.mode === 'host' || this.mode === 'guest' || this.mode === 'manual_sync'; }
  /** Native video surface is only shown while the player view shows a loaded video and no modal covers it. */
  get surfaceVisible() { return this.view === 'player' && this.mediaLoaded && this.engineOk && this.dialog === 'none'; }
  get isPlaying() { return this.status?.phase === 'playing'; }
  get modalOpen() { return this.dialog !== 'none'; }
  get positionMs(): number {
    const s = this.status;
    if (this.mode === 'host' || this.mode === 'guest') {
      const sess = this.session;
      if (sess && sess.clockCalibrated && sess.state) return sess.predictedPositionMs;
    }
    if (this.mode === 'manual_sync' && this.manual?.expectedPositionMs != null && this.manual.state !== 'armed' && this.manual.state !== 'idle') {
      return this.manual.expectedPositionMs;
    }
    return s?.positionMs ?? 0;
  }
  get durationMs(): number | null {
    return this.status?.durationMs ?? this.media?.durationMs ?? this.session?.state?.durationMs ?? null;
  }
  get bufferedMs(): number | null {
    const s = this.status;
    if (!s) return null;
    const pos = s.positionMs;
    return s.cacheDurationMs ?? null;
  }
  get bufferedEndMs(): number | null {
    const s = this.status;
    if (!s) return null;
    const dur = this.durationMs;
    const end = s.positionMs + (s.cacheDurationMs ?? 0);
    return dur ? Math.min(dur, end) : end;
  }

  // ---- lifecycle ----
  async init() {
    try {
      const b = await api.bootstrap();
      this.snapshot = b.snapshot;
      this.player = b.player;
      this.library = b.library;
      this.ready = true;
    } catch (e) {
      this.appError = String(e);
      return;
    }
    await events.onState((s) => this.onState(s));
    await events.onPlayer((p) => {
      this.player = p;
      // `app://player` fires every ~95 ms while playing, so arm the auto-hide timer only when
      // playback *starts* (transition into `playing`). Re-arming it on every tick would keep
      // resetting the 3.2 s countdown and the controls (and, in fullscreen, the control deck)
      // would never hide.
      const phase = p.status?.phase;
      if (phase === 'playing' && this.#lastPhase !== 'playing') this.scheduleHide();
      this.#lastPhase = phase;
    });
    await events.onNotice((n) => this.pushNotice(n));
    await events.onReaction((r) => {
      // Reactions are drawn by the native overlay above the video surface (webview HTML cannot
      // be layered over it). Only meaningful while a networked session is active.
      if (this.view === 'player' && this.inSession) {
        api.overlayReaction(r.kind, r.fromName).catch(() => {});
      }
    });
    await events.onChat((m) => this.onChat(m));
    await events.onUi((c) => this.handleUiCommand(c.command));
    await events.onTailscaleInstall((p) => this.onTsInstall(p));
    await events.onDragDrop((paths) => this.handleDrop(paths));
    setInterval(() => {
      if (this.view === 'diagnostics') this.refreshDiag();
    }, 1000);
  }

  private onState(s: AppSnapshot) {
    const prevMode = this.snapshot?.mode;
    const prevPending = this.#lastPendingCount;
    this.snapshot = s;
    this.#lastPendingCount = s.session?.pendingGuests.length ?? 0;
    // Media opened from outside the UI (CLI argument, OS "open with", drag & drop on Home,
    // single-instance forwarding) must bring the player view to the front.
    const hadMedia = this.#prevHadMedia;
    this.#prevHadMedia = !!s.media;
    if (s.media && !hadMedia && this.view === 'home') this.openPlayer();
    if (s.mode !== 'manual_sync') {
      this.card = null;
    } else if (this.card) {
      const c = s.manual.contract;
      if (c && (c.startAtUtcMs !== this.card.contract.startAtUtcMs || c.positionMs !== this.card.contract.positionMs || c.rate !== this.card.contract.rate)) {
        void this.refreshCard();
      }
    }
    if (s.mode !== prevMode) {
      this.sheet = 'none';
      this.controlsVisible = true;
      if (s.mode !== 'host' && s.mode !== 'guest') {
        // Chat and reactions only exist in a networked session.
        this.chatOpen = false;
        this.chatMessages = [];
        this.chatUnread = 0;
        api.overlayDismissChatPopup().catch(() => {});
      }
      // Never auto-open the left sidebar when a mode starts (the minimal dialog shows the
      // code + confirm); just close session panels that no longer apply when back to Solo.
      if (s.mode !== 'host' && s.mode !== 'guest' && (this.panel === 'together' || this.panel === 'host_setup' || this.panel === 'join_setup')) {
        this.panel = 'none';
      }
      if (s.mode !== 'manual_sync' && (this.panel === 'manual' || this.panel === 'host_setup' || this.panel === 'join_setup')) {
        this.panel = 'none';
      }
    }
    if (s.mode === 'host' && this.#lastPendingCount > prevPending && this.view === 'player') {
      this.panel = 'together';
      this.controlsVisible = true;
    }
  }

  private handleUiCommand(command: string) {
    if (command === 'toggle-fullscreen') void this.toggleFullscreen();
    else if (command === 'exit-fullscreen') void this.setFullscreen(false);
    else if (command === 'reveal') this.showControls();
  }

  // ---- controls visibility (cinematic auto-hide) ----
  showControls() {
    this.controlsVisible = true;
    this.scheduleHide();
  }

  scheduleHide() {
    clearTimeout(this.#hideTimer);
    const cinematic = this.snapshot?.prefs.cinematic ?? true;
    if (!cinematic) return;
    this.#hideTimer = setTimeout(() => {
      const canHide = this.view === 'player' && this.panel === 'none' && this.sheet === 'none' && this.dialog === 'none' && !this.chatOpen && this.isPlaying && this.mediaLoaded;
      if (canHide) this.controlsVisible = false;
    }, 3200);
  }

  // ---- dialogs & views ----
  openDialog(kind: DialogKind, payload: Record<string, unknown> = {}) {
    this.dialog = kind;
    this.dialogPayload = payload;
    this.controlsVisible = true;
    if (kind === 'host') this.hostStarted = false;
    if (kind === 'join') this.joinSubmitted = false;
    if (kind === 'manual') this.manualCode = null;
  }
  closeDialog() {
    this.dialog = 'none';
    this.dialogPayload = {};
    this.hostStarted = false;
    this.joinSubmitted = false;
    this.manualCode = null;
    this.scheduleHide();
  }
  setView(v: View) {
    this.view = v;
    this.sheet = 'none';
    if (v !== 'player') {
      this.controlsVisible = true;
      this.panel = 'none';
      this.chatOpen = false;
    } else {
      this.scheduleHide();
    }
    if (v === 'diagnostics') void this.refreshDiag();
    if (v === 'library' || v === 'home' || v === 'settings') void this.refreshLibrary();
  }
  openPlayer() {
    this.view = 'player';
    this.controlsVisible = true;
    this.scheduleHide();
  }
  togglePanel(p: Exclude<SidePanel, 'none'>) {
    const opening = this.panel !== p;
    this.panel = opening ? p : 'none';
    // Narrow windows cannot fit both sidebars: opening one closes the chat (and vice versa).
    if (opening && typeof window !== 'undefined' && window.innerWidth < 1100) this.chatOpen = false;
    this.controlsVisible = true;
    this.scheduleHide();
  }

  // ---- unified watch-together / manual-sync flows ----
  /** The single "watch together" button: idle → minimal dialog; engaged → left sidebar. */
  openTogetherFlow() {
    if (this.engaged) {
      this.togglePanel(this.mode === 'manual_sync' ? 'manual' : 'together');
    } else {
      this.openDialog('together');
    }
  }
  openHostAdvanced() {
    this.dialog = 'none';
    this.dialogPayload = {};
    this.panel = 'host_setup';
    this.controlsVisible = true;
    void this.refreshNetwork();
  }
  openJoinAdvanced() {
    this.dialog = 'none';
    this.dialogPayload = {};
    this.panel = 'join_setup';
    this.controlsVisible = true;
    void this.refreshNetwork();
  }
  openManualAdvanced() {
    this.dialog = 'none';
    this.dialogPayload = {};
    this.hostStarted = false;
    this.joinSubmitted = false;
    this.manualCode = null;
    this.openPlayer();
    this.panel = 'manual';
  }

  // ---- chat ----
  private onChat(m: ChatUi) {
    const item: ChatUi = { ...m, text: m.text.slice(0, 500) };
    this.chatMessages = [...this.chatMessages.slice(-199), item];
    const own = !!m.fromDeviceId && m.fromDeviceId === this.snapshot?.deviceId;
    if (!own && !this.chatOpen) {
      this.chatUnread += 1;
      if (this.view === 'player') api.overlayChatPopup(m.fromName, item.text).catch(() => {});
    }
  }
  toggleChat() {
    const next = !this.chatOpen;
    this.chatOpen = next;
    if (next) {
      this.chatUnread = 0;
      api.overlayDismissChatPopup().catch(() => {});
      if (typeof window !== 'undefined' && window.innerWidth < 1100) this.panel = 'none';
      this.controlsVisible = true;
    }
    this.scheduleHide();
  }
  async sendChat(text: string): Promise<boolean> {
    const clean = text.trim();
    if (!clean) return true;
    if (clean.length > 500) {
      this.notify('warning', 'پیام حداکثر ۵۰۰ کاراکتر است.');
      return false;
    }
    try {
      await api.intent({ intent: 'chat', text: clean });
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }
  dismissChatPopup() {
    api.overlayDismissChatPopup().catch(() => {});
  }
  toggleSheet(s: Exclude<Sheet, 'none'>) {
    this.sheet = this.sheet === s ? 'none' : s;
    this.controlsVisible = true;
  }
  closeSheet() { this.sheet = 'none'; this.scheduleHide(); }

  // ---- notices ----
  pushNotice(n: NoticeUi) {
    const item = { ...n, id: n.id || this.#noticeSeq-- };
    this.notices = [...this.notices.slice(-3), item];
    const ttl = n.kind === 'error' ? 9000 : n.kind === 'warning' ? 7000 : 5000;
    setTimeout(() => this.dismissNotice(item.id), ttl);
  }
  dismissNotice(id: number) {
    this.notices = this.notices.filter((n) => n.id !== id);
  }
  notify(kind: NoticeUi['kind'], message: string) {
    this.pushNotice({ id: this.#noticeSeq--, kind, code: 'ui', message, atMs: Date.now() });
  }
  fail(e: unknown) {
    const msg = typeof e === 'string' ? e : e instanceof Error ? e.message : String(e);
    this.notify('error', msg);
  }
  async copy(text: string, label = 'کپی شد.') {
    const ok = await copyText(text);
    this.notify(ok ? 'success' : 'error', ok ? label : 'کپی در حافظه ممکن نشد.');
  }

  // ---- playback ----
  async togglePlay() { try { await api.intent({ intent: 'toggle_play' }); } catch (e) { this.fail(e); } }
  async play() { try { await api.intent({ intent: 'play' }); } catch (e) { this.fail(e); } }
  async pause() { try { await api.intent({ intent: 'pause' }); } catch (e) { this.fail(e); } }
  async seekBy(deltaMs: number) { try { await api.intent({ intent: 'seek_by', delta_ms: deltaMs }); } catch (e) { this.fail(e); } }
  async seekTo(positionMs: number) {
    const dur = this.durationMs;
    let pos = Math.max(0, positionMs);
    if (dur && dur > 0) pos = Math.min(pos, Math.max(0, dur - 250));
    try { await api.intent({ intent: 'seek', position_ms: pos }); } catch (e) { this.fail(e); }
  }
  async setRate(rate: number) { try { await api.intent({ intent: 'set_rate', rate }); } catch (e) { this.fail(e); } }
  async react(kind: string) { if (!this.inSession) return; try { await api.intent({ intent: 'reaction', kind }); } catch (e) { this.fail(e); } }
  async control(name: string, value?: number | null, text?: string | null) {
    try { await api.control(name, value ?? null, text ?? null); } catch (e) { this.fail(e); }
  }
  async toggleSubtitles() { await this.control('toggle_subtitles'); }
  async setSubtitlesEnabled(on: boolean) { if ((this.snapshot?.prefs.subtitlesEnabled ?? false) !== on) await this.control('toggle_subtitles'); }
  async toggleMute() { await this.control('toggle_mute'); }
  async stepFrame(dir: 1 | -1) { await this.control(dir > 0 ? 'step_forward' : 'step_backward'); }

  // ---- opening media ----
  async openFiles() {
    try {
      const files = await pickVideoFiles(true);
      if (!files.length) return;
      await api.openSources(files, true);
      this.openPlayer();
    } catch (e) { this.fail(e); }
  }
  async openPath(path: string) {
    try {
      await api.openSources([path], true);
      this.openPlayer();
    } catch (e) { this.fail(e); }
  }
  async openUrl(url: string) {
    try {
      await api.openUrl(url);
      this.closeDialog();
      this.openPlayer();
    } catch (e) { this.fail(e); }
  }
  async handleDrop(paths: string[]) {
    if (!paths.length) return;
    const subs = paths.filter(isSubtitlePath);
    const videos = paths.filter((p) => !isSubtitlePath(p));
    if (videos.length) {
      try {
        await api.openSources(videos, true);
        this.openPlayer();
        if (subs.length) {
          // dropped together with the video: attach the first subtitle
          await new Promise((r) => setTimeout(r, 1200));
          await this.control('add_subtitle', null, subs[0]);
        }
      } catch (e) { this.fail(e); }
    } else if (subs.length) {
      await this.control('add_subtitle', null, subs[0]);
    }
  }
  async addSubtitleFromDialog() {
    try {
      const p = await pickSubtitleFromApi();
      if (p) await this.control('add_subtitle', null, p);
    } catch (e) { this.fail(e); }
  }

  // ---- playlist ----
  async playlistPlay(index: number) {
    try { await api.playlistPlay(index); this.openPlayer(); } catch (e) { this.fail(e); }
  }
  async playlistNext() { try { await api.playlistNext(); } catch (e) { this.fail(e); } }
  async playlistPrev() { try { await api.playlistPrev(); } catch (e) { this.fail(e); } }
  async playlistRemove(index: number) { try { await api.playlistRemove(index); await this.refreshLibrary(); } catch (e) { this.fail(e); } }
  async playlistClear() { try { await api.playlistClear(); } catch (e) { this.fail(e); } }
  async playlistSave(name: string) {
    try { await api.playlistSave(name); await this.refreshLibrary(); this.closeDialog(); this.notify('success', 'پلی‌لیست ذخیره شد.'); } catch (e) { this.fail(e); }
  }
  async playlistLoad(id: number) {
    try { await api.playlistLoad(id); this.openPlayer(); } catch (e) { this.fail(e); }
  }
  async playlistDelete(id: number) {
    try { await api.playlistDelete(id); await this.refreshLibrary(); } catch (e) { this.fail(e); }
  }

  // ---- library ----
  async refreshLibrary() {
    try { this.library = await api.libraryGet(); } catch { /* ignore */ }
  }
  async historyRemove(source: string) { try { await api.historyRemove(source); await this.refreshLibrary(); } catch (e) { this.fail(e); } }
  async historyClear() { try { await api.historyClear(); await this.refreshLibrary(); } catch (e) { this.fail(e); } }
  async favoriteSet(source: string, favorite: boolean) { try { await api.favoriteSet(source, favorite); await this.refreshLibrary(); } catch (e) { this.fail(e); } }
  async bookmarkAdd(source: string, title: string, positionMs: number, note: string | null) {
    try { await api.bookmarkAdd(source, title, positionMs, note); await this.refreshLibrary(); this.notify('success', 'نشانک ذخیره شد.'); } catch (e) { this.fail(e); }
  }
  async bookmarkRemove(id: number) { try { await api.bookmarkRemove(id); await this.refreshLibrary(); } catch (e) { this.fail(e); } }

  // ---- session: host / guest ----
  async hostStart(opts: HostStartOptions): Promise<boolean> {
    try {
      await api.hostStart(opts);
      this.openPlayer();
      this.panel = 'none';
      this.dialog = 'host';
      this.dialogPayload = {};
      this.hostStarted = true;
      this.controlsVisible = true;
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }
  async hostStop() {
    try {
      await api.hostStop();
      this.closeDialog();
      this.panel = 'none';
      this.chatOpen = false;
      this.chatMessages = [];
      this.chatUnread = 0;
      this.dismissChatPopup();
    } catch (e) { this.fail(e); }
  }
  async hostNewInvite() { try { await api.hostNewInvite(); } catch (e) { this.fail(e); } }
  async hostRevokeInvites() { try { await api.hostRevokeInvites(); } catch (e) { this.fail(e); } }
  async hostResolveGuest(connId: number, accept: boolean) { try { await api.hostResolveGuest(connId, accept); } catch (e) { this.fail(e); } }
  async hostKick(deviceId: string) { try { await api.hostKick(deviceId); } catch (e) { this.fail(e); } }
  async hostSetControlMode(mode: ControlMode) { try { await api.hostSetControlMode(mode); } catch (e) { this.fail(e); } }
  async hostSetBufferingPolicy(policy: BufferingPolicy) { try { await api.hostSetBufferingPolicy(policy); } catch (e) { this.fail(e); } }
  async hostGrantControl(deviceId: string, grant: boolean) { try { await api.hostGrantControl(deviceId, grant); } catch (e) { this.fail(e); } }
  async hostConfirmMatch(deviceId: string, offsetMs: number) { try { await api.hostConfirmMatch(deviceId, offsetMs); } catch (e) { this.fail(e); } }
  async hostTransferPropose(deviceId: string) { try { await api.hostTransferPropose(deviceId); } catch (e) { this.fail(e); } }
  async hostTransferCancel() { try { await api.hostTransferCancel(); } catch (e) { this.fail(e); } }
  async guestTransferRespond(accept: boolean) { try { await api.guestTransferRespond(accept); } catch (e) { this.fail(e); } }
  async guestJoin(opts: JoinOptions): Promise<boolean> {
    try {
      await api.guestJoin(opts);
      this.openPlayer();
      this.panel = 'none';
      this.dialog = 'join';
      this.dialogPayload = {};
      this.joinSubmitted = true;
      this.controlsVisible = true;
      return true;
    } catch (e) {
      this.fail(e);
      return false;
    }
  }
  async guestLeave() {
    try {
      await api.guestLeave();
      this.panel = 'none';
      this.chatOpen = false;
      this.chatMessages = [];
      this.chatUnread = 0;
      this.dismissChatPopup();
    } catch (e) { this.fail(e); }
  }
  async requestControl() { try { await api.intent({ intent: 'request_control' }); } catch (e) { this.fail(e); } }
  async releaseControl() { try { await api.intent({ intent: 'release_control' }); } catch (e) { this.fail(e); } }

  // ---- manual sync ----
  async manualMakeCard(positionMs?: number | null, startInMs?: number | null, title?: string | null): Promise<SyncCardResult | null> {
    try {
      const res = await api.manualMakeCard(positionMs ?? null, startInMs ?? null, title ?? null);
      this.card = res;
      this.openPlayer();
      this.panel = 'none';
      this.dialog = 'manual';
      this.dialogPayload = {};
      this.hostStarted = false;
      this.joinSubmitted = false;
      this.manualCode = res.code;
      this.controlsVisible = true;
      return res;
    } catch (e) { this.fail(e); return null; }
  }
  async manualApplyCard(input: string): Promise<TimeContract | null> {
    try {
      const c = await api.manualApplyCard(input);
      this.openPlayer();
      this.panel = 'none';
      this.dialog = 'manual';
      this.dialogPayload = {};
      this.hostStarted = false;
      this.joinSubmitted = false;
      this.manualCode = '';
      this.controlsVisible = true;
      try {
        this.card = await api.manualCard();
        this.manualCode = this.card?.code ?? '';
      } catch { /* the contract is active; card refresh is best-effort */ }
      return c;
    } catch (e) { this.fail(e); return null; }
  }
  async manualCancel() { try { await api.manualCancel(); this.card = null; } catch (e) { this.fail(e); } }
  async refreshCard() {
    try { this.card = await api.manualCard(); } catch { /* no active contract */ }
  }
  async manualRescheduleAndRefresh(startAtUtcMs: number | null) {
    try { await api.manualReschedule(startAtUtcMs); await this.refreshCard(); } catch (e) { this.fail(e); }
  }
  async manualUpdateAndRefresh(positionMs: number | null, rate: number | null) {
    try { await api.manualUpdate(positionMs, rate); await this.refreshCard(); } catch (e) { this.fail(e); }
  }
  async manualJoinLate() { try { await api.manualJoinLate(); } catch (e) { this.fail(e); } }
  async manualResume() { try { await api.manualResume(); } catch (e) { this.fail(e); } }
  async manualReschedule(startAtUtcMs: number | null) { try { await api.manualReschedule(startAtUtcMs); } catch (e) { this.fail(e); } }
  async manualUpdate(positionMs: number | null, rate: number | null) { try { await api.manualUpdate(positionMs, rate); } catch (e) { this.fail(e); } }

  // ---- network ----
  async refreshNetwork() {
    try { this.net = await api.networkOverview(); } catch (e) { this.fail(e); }
  }

  // ---- in-app Tailscale install / login ----
  private onTsInstall(p: TsInstallUi) {
    this.tsInstall = p;
    if (p.phase === 'done' || p.phase === 'connected' || p.phase === 'error') void this.refreshNetwork();
    if (p.phase === 'done') this.notify('success', 'Tailscale نصب شد و سرویس tailscaled فعال است.');
    if (p.phase === 'connected') this.notify('success', p.detail || 'Tailscale متصل شد.');
  }
  async openTsInstall() {
    this.tsInstallOpen = true;
    this.controlsVisible = true;
    try { this.tsInstall = await api.tailscaleInstallStatus(); } catch (e) { this.fail(e); }
  }
  closeTsInstall() {
    if (this.tsInstall?.active) return;
    this.tsInstallOpen = false;
  }
  async startTsInstall() {
    try {
      await api.tailscaleInstallStart();
    } catch (e) {
      this.fail(e);
      try { this.tsInstall = await api.tailscaleInstallStatus(); } catch { /* ignore */ }
    }
  }
  async startTsLogin() {
    this.tsInstallOpen = true;
    try {
      await api.tailscaleLoginStart();
    } catch (e) {
      this.fail(e);
    }
  }
  async cancelTsLogin() {
    try { await api.tailscaleLoginCancel(); } catch (e) { this.fail(e); }
  }
  async openTsLoginUrl() {
    const url = this.tsInstall?.loginUrl;
    if (!url) return;
    try { await api.tailscaleLoginOpen(url); } catch (e) { this.fail(e); }
  }

  async runPing(target: string) {
    this.ping = { target, result: null, pending: true };
    try {
      const result = await api.tailscalePing(target);
      this.ping = { target, result, pending: false };
    } catch (e) {
      this.ping = { target, result: null, pending: false };
      this.fail(e);
    }
  }
  async runNetcheck() {
    try { this.netcheck = await api.tailscaleNetcheck(); } catch (e) { this.fail(e); }
  }

  // ---- diagnostics ----
  async refreshDiag() {
    try { this.diag = await api.diagSnapshot(); } catch { /* runtime may be busy */ }
  }
  async exportDiagToFile(path: string) {
    try {
      const saved = await api.diagExport(path);
      this.notify('success', `خروجی تشخیص ذخیره شد: ${saved}`);
    } catch (e) { this.fail(e); }
  }
  async copyDiag() {
    try {
      const text = await api.diagExport(null);
      await this.copy(text, 'خروجی تشخیص (پاک‌سازی‌شده) کپی شد.');
    } catch (e) { this.fail(e); }
  }

  // ---- window ----
  async toggleFullscreen() { await this.setFullscreen(!this.fullscreen); }
  async setFullscreen(fullscreen: boolean) {
    try { await api.setFullscreen(fullscreen); } catch (e) { this.fail(e); }
    this.controlsVisible = true;
    this.scheduleHide();
  }
  async toggleMiniPlayer() {
    const next = !(this.snapshot?.miniPlayer ?? false);
    try { await api.setMiniPlayer(next); } catch (e) { this.fail(e); }
  }
  async toggleAmbient() {
    const next = !(this.snapshot?.ambientMode ?? false);
    try { await api.setAmbient(next); } catch (e) { this.fail(e); }
  }
  async savePrefs(patch: Record<string, unknown> | Partial<Preferences>) {
    if (!this.snapshot) return;
    const next = { ...this.snapshot.prefs, ...(patch as Record<string, unknown>) };
    try {
      const saved = await api.setPrefs(next);
      if (this.snapshot) this.snapshot = { ...this.snapshot, prefs: saved as typeof this.snapshot.prefs };
    } catch (e) { this.fail(e); }
  }
  async setDeviceName(name: string) {
    try { const clean = await api.setDeviceName(name); if (this.snapshot) this.snapshot = { ...this.snapshot, deviceName: clean }; this.notify('success', 'نام دستگاه ذخیره شد.'); } catch (e) { this.fail(e); }
  }
}

async function pickSubtitleFromApi(): Promise<string | null> {
  const { pickSubtitleFile } = await import('./api');
  return pickSubtitleFile();
}

export const app = new AppStore();

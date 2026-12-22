// Thin typed wrappers around Tauri commands, events and the official dialog/clipboard plugins.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import { writeText as clipboardWrite } from '@tauri-apps/plugin-clipboard-manager';
import type {
  Bootstrap, Bookmark, BufferingPolicy, ControlMode, DiagnosticsSnapshot, HostStartOptions, Intent, InviteUi,
  JoinOptions, LibraryUi, NetcheckSummary, NetworkUi, PingResult, SyncCardResult, TimeContract, TsInstallUi,
} from './types';

const VIDEO_EXTENSIONS = ['mp4', 'mkv', 'avi', 'webm', 'mov', 'mpeg', 'mpg', 'ts', 'm4v', 'm2ts', 'mts', 'flv', 'wmv', '3gp', 'ogv'];
const SUBTITLE_EXTENSIONS = ['srt', 'ass', 'ssa', 'vtt'];

export const api = {
  bootstrap: () => invoke<Bootstrap>('get_bootstrap'),
  openSources: (sources: string[], autoplay = true) => invoke<void>('open_sources', { sources, autoplay }),
  openUrl: (url: string) => invoke<void>('open_url', { url }),
  intent: (intent: Intent) => invoke<void>('session_intent', { intent }),
  control: (control: string, value?: number | null, text?: string | null) => invoke<void>('player_control', { control, value: value ?? null, text: text ?? null }),

  hostStart: (opts: HostStartOptions) => invoke<void>('host_start', { opts }),
  hostStop: () => invoke<void>('host_stop'),
  hostNewInvite: () => invoke<InviteUi>('host_new_invite'),
  hostRevokeInvites: () => invoke<void>('host_revoke_invites'),
  hostResolveGuest: (connId: number, accept: boolean) => invoke<void>('host_resolve_guest', { connId, accept }),
  hostKick: (deviceId: string) => invoke<void>('host_kick', { deviceId }),
  hostSetControlMode: (mode: ControlMode) => invoke<void>('host_set_control_mode', { mode }),
  hostSetBufferingPolicy: (policy: BufferingPolicy) => invoke<void>('host_set_buffering_policy', { policy }),
  hostGrantControl: (deviceId: string, grant: boolean) => invoke<void>('host_grant_control', { deviceId, grant }),
  hostConfirmMatch: (deviceId: string, offsetMs: number) => invoke<void>('host_confirm_match', { deviceId, offsetMs }),
  hostTransferPropose: (deviceId: string) => invoke<void>('host_transfer_propose', { deviceId }),
  hostTransferCancel: () => invoke<void>('host_transfer_cancel'),
  guestTransferRespond: (accept: boolean) => invoke<void>('guest_transfer_respond', { accept }),

  guestJoin: (opts: JoinOptions) => invoke<void>('guest_join', { opts }),
  guestLeave: () => invoke<void>('guest_leave'),

  manualMakeCard: (positionMs?: number | null, startInMs?: number | null, title?: string | null) =>
    invoke<SyncCardResult>('manual_make_card', { positionMs: positionMs ?? null, startInMs: startInMs ?? null, title: title ?? null }),
  manualCard: () => invoke<SyncCardResult>('manual_card'),
  manualApplyCard: (input: string) => invoke<TimeContract>('manual_apply_card', { input }),
  manualCancel: () => invoke<void>('manual_cancel'),
  manualJoinLate: () => invoke<void>('manual_join_late'),
  manualResume: () => invoke<void>('manual_resume'),
  manualReschedule: (startAtUtcMs: number | null) => invoke<TimeContract>('manual_reschedule', { startAtUtcMs }),
  manualUpdate: (positionMs: number | null, rate: number | null) => invoke<TimeContract>('manual_update', { positionMs, rate }),

  playlistPlay: (index: number) => invoke<void>('playlist_play', { index }),
  playlistNext: () => invoke<void>('playlist_next'),
  playlistPrev: () => invoke<void>('playlist_prev'),
  playlistRemove: (index: number) => invoke<void>('playlist_remove', { index }),
  playlistClear: () => invoke<void>('playlist_clear'),
  playlistSave: (name: string) => invoke<number>('playlist_save', { name }),
  playlistLoad: (id: number) => invoke<void>('playlist_load', { id }),
  playlistDelete: (id: number) => invoke<void>('playlist_delete', { id }),

  libraryGet: () => invoke<LibraryUi>('library_get'),
  historyRemove: (source: string) => invoke<void>('history_remove', { source }),
  historyClear: () => invoke<void>('history_clear'),
  favoriteSet: (source: string, favorite: boolean) => invoke<void>('favorite_set', { source, favorite }),
  bookmarkAdd: (source: string, title: string, positionMs: number, note: string | null) => invoke<number>('bookmark_add', { source, title, positionMs, note }),
  bookmarkRemove: (id: number) => invoke<void>('bookmark_remove', { id }),

  setPrefs: (prefs: unknown) => invoke<unknown>('set_prefs', { prefs }),
  setAmbient: (enabled: boolean) => invoke<void>('set_ambient', { enabled }),
  setDeviceName: (name: string) => invoke<string>('set_device_name', { name }),

  networkOverview: () => invoke<NetworkUi>('network_overview'),
  tailscalePing: (target: string) => invoke<PingResult>('tailscale_ping', { target }),
  tailscaleNetcheck: () => invoke<NetcheckSummary>('tailscale_netcheck'),
  tailscaleInstallStart: () => invoke<void>('tailscale_install_start'),
  tailscaleInstallStatus: () => invoke<TsInstallUi>('tailscale_install_status'),
  tailscaleLoginStart: () => invoke<void>('tailscale_login_start'),
  tailscaleLoginCancel: () => invoke<void>('tailscale_login_cancel'),
  tailscaleLoginOpen: (url: string) => invoke<void>('tailscale_login_open', { url }),

  diagSnapshot: () => invoke<DiagnosticsSnapshot>('diag_snapshot'),
  diagExport: (path?: string | null) => invoke<string>('diag_export', { path: path ?? null }),

  setVideoSurface: (x: number, y: number, width: number, height: number, visible: boolean, pixelRatio: number) =>
    invoke<void>('set_video_surface', { x, y, width, height, visible, pixelRatio }),
  overlayReaction: (kind: string, fromName: string | null) => invoke<void>('overlay_reaction', { kind, fromName }),
  overlayChatPopup: (fromName: string | null, text: string) => invoke<void>('overlay_chat_popup', { fromName, text }),
  overlayDismissChatPopup: () => invoke<void>('overlay_dismiss_chat_popup'),
  setFullscreen: (fullscreen: boolean) => invoke<void>('set_fullscreen', { fullscreen }),
  setMiniPlayer: (enabled: boolean) => invoke<void>('set_mini_player', { enabled }),
};

// --- Events emitted by the Rust runtime ---
export const events = {
  onState: (cb: (payload: Bootstrap['snapshot']) => void): Promise<UnlistenFn> => listen('app://state', (e) => cb(e.payload as never)),
  onPlayer: (cb: (payload: Bootstrap['player']) => void): Promise<UnlistenFn> => listen('app://player', (e) => cb(e.payload as never)),
  onNotice: (cb: (payload: import('./types').NoticeUi) => void): Promise<UnlistenFn> => listen('app://notice', (e) => cb(e.payload as never)),
  onReaction: (cb: (payload: import('./types').ReactionUi) => void): Promise<UnlistenFn> => listen('app://reaction', (e) => cb(e.payload as never)),
  onChat: (cb: (payload: import('./types').ChatUi) => void): Promise<UnlistenFn> => listen('app://chat', (e) => cb(e.payload as never)),
  onUi: (cb: (payload: import('./types').UiCommand) => void): Promise<UnlistenFn> => listen('app://ui', (e) => cb(e.payload as never)),
  onTailscaleInstall: (cb: (payload: import('./types').TsInstallUi) => void): Promise<UnlistenFn> =>
    listen('app://tailscale-install', (e) => cb(e.payload as never)),
  onDragDrop: async (cb: (paths: string[]) => void): Promise<UnlistenFn> => {
    const wv = getCurrentWebview();
    return wv.onDragDropEvent((event) => {
      const p = event.payload as { type: string; paths?: string[] };
      if (p.type === 'drop' && p.paths && p.paths.length > 0) cb(p.paths);
    });
  },
};

// --- Native dialogs (Rust-side plugin: the frontend only receives chosen paths) ---
export async function pickVideoFiles(multiple: boolean): Promise<string[]> {
  const res = await openDialog({ multiple, directory: false, title: 'انتخاب فیلم', filters: [{ name: 'ویدیو', extensions: VIDEO_EXTENSIONS }] });
  if (!res) return [];
  return Array.isArray(res) ? res : [res];
}

export async function pickSubtitleFile(): Promise<string | null> {
  const res = await openDialog({ multiple: false, directory: false, title: 'انتخاب زیرنویس', filters: [{ name: 'زیرنویس', extensions: SUBTITLE_EXTENSIONS }] });
  if (!res) return null;
  return Array.isArray(res) ? (res[0] ?? null) : res;
}

export async function pickSavePath(defaultName: string): Promise<string | null> {
  const res = await saveDialog({ defaultPath: defaultName, title: 'ذخیرهٔ خروجی تشخیص' });
  return res ?? null;
}

export function isSubtitlePath(path: string): boolean {
  const ext = path.toLowerCase().split('.').pop() ?? '';
  return SUBTITLE_EXTENSIONS.includes(ext);
}

export async function copyText(text: string): Promise<boolean> {
  try {
    await clipboardWrite(text);
    return true;
  } catch {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      return false;
    }
  }
}

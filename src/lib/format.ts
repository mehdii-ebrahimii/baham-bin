// Formatting helpers (Persian UI, LTR numerals for timecodes and measurements).

export function formatTime(ms: number | null | undefined, withHours = true): string {
  if (ms == null || !isFinite(ms)) return withHours ? '0:00:00' : '0:00';
  const neg = ms < 0;
  const total = Math.floor(Math.abs(ms) / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const body = h > 0 || withHours ? `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}` : `${m}:${String(s).padStart(2, '0')}`;
  return neg ? `-${body}` : body;
}

export function formatMs(ms: number | null | undefined, digits = 0): string {
  if (ms == null || !isFinite(ms)) return '—';
  return `${ms.toFixed(digits)} ms`;
}

export function formatSignedMs(ms: number | null | undefined, digits = 0): string {
  if (ms == null || !isFinite(ms)) return '—';
  const sign = ms > 0 ? '+' : ms < 0 ? '−' : '';
  return `${sign}${Math.abs(ms).toFixed(digits)} ms`;
}

export function formatPercent(x: number, digits = 1): string {
  return `${(x * 100).toFixed(digits)}٪`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !isFinite(bytes) || bytes <= 0) return '—';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let v = bytes;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(v >= 100 || i === 0 ? 0 : 1)} ${units[i]}`;
}

export function formatBitrate(bps: number | null | undefined): string {
  if (bps == null || !isFinite(bps) || bps <= 0) return '—';
  if (bps >= 1_000_000) return `${(bps / 1_000_000).toFixed(2)} Mbps`;
  return `${Math.round(bps / 1000)} kbps`;
}

/** Local wall-clock time (HH:MM:SS) of an absolute UTC instant. */
export function formatLocalClock(utcMs: number): string {
  const d = new Date(utcMs);
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}`;
}

export function formatLocalDateTime(utcMs: number): string {
  try {
    return new Intl.DateTimeFormat('fa-IR', { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(utcMs));
  } catch {
    return new Date(utcMs).toLocaleString();
  }
}

export function formatAgo(msAgo: number | null | undefined): string {
  if (msAgo == null || !isFinite(msAgo)) return '—';
  const s = Math.max(0, Math.round(msAgo / 1000));
  if (s < 3) return 'هم‌اکنون';
  if (s < 60) return `${s} ثانیه پیش`;
  const m = Math.round(s / 60);
  if (m < 60) return `${m} دقیقه پیش`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} ساعت پیش`;
  return `${Math.round(h / 24)} روز پیش`;
}

export function formatCountdown(ms: number): string {
  const s = Math.max(0, Math.ceil(ms / 1000));
  if (s >= 3600) return formatTime(ms);
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}

export function ctrl(phase: string | null | undefined): string {
  switch (phase) {
    case 'empty': return 'خالی';
    case 'loading': return 'در حال بارگذاری';
    case 'ready': return 'آماده';
    case 'playing': return 'در حال پخش';
    case 'paused': return 'متوقف';
    case 'buffering': return 'بافرینگ';
    case 'seeking': return 'پرش';
    case 'ended': return 'پایان';
    case 'error': return 'خطا';
    default: return phase ?? '—';
  }
}

export function sourceKindLabel(kind: string): string {
  switch (kind) {
    case 'local_file': return 'فایل محلی';
    case 'direct_url': return 'نشانی مستقیم';
    case 'hls': return 'HLS / M3U8';
    case 'dash': return 'DASH / MPD';
    default: return kind;
  }
}

export function matchStatusLabel(status: string): string {
  switch (status) {
    case 'exact': return 'دقیقاً همان فایل';
    case 'equivalent': return 'هم‌خط‌زمان (کیفیت متفاوت)';
    case 'probable': return 'محتمل / هم‌مدت';
    case 'offset_required': return 'نیازمند آفست زمانی';
    case 'different_cut': return 'نسخهٔ متفاوت (کات/تدوین دیگر)';
    case 'mismatch': return 'ناسازگار';
    case 'unverified': return 'تأییدنشده — نیازمند تأیید دستی';
    default: return status;
  }
}

export function matchWarningLabel(w: string): string {
  switch (w) {
    case 'resolution_differs': return 'رزولوشن متفاوت';
    case 'codec_differs': return 'کدک متفاوت';
    case 'bitrate_differs': return 'بیت‌ریت متفاوت';
    case 'container_differs': return 'کانتینر متفاوت';
    case 'audio_differs': return 'صدا متفاوت';
    case 'duration_delta': return 'اختلاف مدت';
    case 'hash_unavailable': return 'هش کامل در دسترس نیست';
    case 'fingerprint_differs': return 'اثر انگشت نمونه‌برداری متفاوت';
    case 'offset_suggested': return 'آفست پیشنهاد شد';
    default: return w;
  }
}

export function actionLabel(action: string): string {
  switch (action) {
    case 'play': case 'start_playback': return 'شروع پخش';
    case 'resume': return 'ادامهٔ پخش';
    case 'pause': return 'توقف پخش';
    case 'seek': return 'پرش';
    case 'set_rate': case 'rate_change': return 'تغییر سرعت';
    case 'hold': return 'آماده‌باش';
    case 'load_media': return 'بارگذاری فیلم';
    default: return action;
  }
}

export function controlModeLabel(mode: string): string {
  switch (mode) {
    case 'host_only': return 'فقط میزبان';
    case 'shared': return 'کنترل مشترک';
    case 'request_control': return 'با درخواست کنترل';
    case 'guest_view_only': return 'فقط تماشا';
    default: return mode;
  }
}

export function bufferingPolicyLabel(p: string): string {
  return p === 'strict' ? 'سخت‌گیرانه (همه متوقف می‌شوند)' : 'مستقل (هر دستگاه خودش جبران می‌کند)';
}

export function netKindLabel(kind: string | null | undefined): string {
  switch (kind) {
    case 'tailscale': return 'Tailscale';
    case 'lan': return 'شبکهٔ محلی';
    case 'loopback': return 'Loopback (همین دستگاه)';
    default: return kind ?? '—';
  }
}

export function hwdecLabel(v: string | null | undefined): string {
  if (!v || v === 'no') return 'نرم‌افزاری';
  return v;
}

export function reactionEmoji(kind: string): string {
  switch (kind) {
    case 'heart': return '❤️';
    case 'like': return '👍';
    case 'laugh': return '😂';
    case 'wow': return '😮';
    case 'sad': return '😢';
    case 'fire': return '🔥';
    case 'popcorn': return '🍿';
    default: return '✨';
  }
}

export const REACTION_KINDS = ['heart', 'like', 'laugh', 'wow', 'sad', 'fire', 'popcorn'];

export function shortHash(h: string | null | undefined): string {
  if (!h) return '—';
  const [algo, hex] = h.includes(':') ? h.split(':') : ['', h];
  return `${algo}:${hex.slice(0, 10)}…`;
}

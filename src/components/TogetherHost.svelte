<script lang="ts">
  import {
    X, Copy, RefreshCw, Ban, Check, UserX, ShieldCheck, Crown, Radio, Timer, Users, Play, Pause,
    TriangleAlert, CircleCheck, Clock, Hand, Shuffle, LogOut, LoaderCircle, Send,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import {
    formatAgo, formatCountdown, formatLocalClock, formatSignedMs, formatTime, matchStatusLabel, matchWarningLabel,
    controlModeLabel, netKindLabel, actionLabel,
  } from '../lib/format';
  import AdvancedSection from './AdvancedSection.svelte';

  const snap = $derived(app.snapshot!);
  const s = $derived(snap.session!);
  let confirmKick = $state<string | null>(null);
  let confirmTransfer = $state<string | null>(null);
  let confirmStop = $state(false);
  let offsetDrafts = $state<Record<string, string>>({});
  let busy = $state<string | null>(null);

  const modes: { v: 'host_only' | 'shared' | 'request_control' | 'guest_view_only'; label: string; hint: string }[] = [
    { v: 'host_only', label: 'فقط میزبان', hint: 'فقط شما پخش را کنترل می‌کنید.' },
    { v: 'shared', label: 'مشترک', hint: 'همه می‌توانند پخش/توقف/پرش بدهند؛ میزبان ترتیب را تعیین می‌کند.' },
    { v: 'request_control', label: 'با درخواست', hint: 'مهمان برای کنترل باید از شما اجازه بگیرد.' },
    { v: 'guest_view_only', label: 'فقط تماشا', hint: 'مهمان‌ها فقط تماشا و واکنش می‌کنند.' },
  ];

  const connectedGuests = $derived(s.participants.filter((p) => p.role === 'guest' && p.connected).length);

  function nameOf(deviceId: string): string {
    if (deviceId === snap.deviceId) return snap.deviceName;
    return s.participants.find((p) => p.deviceId === deviceId)?.name ?? 'مهمان';
  }
  function defaultOffsetSec(deviceId: string): string {
    const p = s.participants.find((x) => x.deviceId === deviceId);
    const v = p?.matchResult?.suggestedOffsetMs ?? 0;
    return (v / 1000).toString();
  }
  async function confirmMatch(deviceId: string) {
    const raw = offsetDrafts[deviceId] ?? defaultOffsetSec(deviceId);
    const sec = Number(raw);
    if (!isFinite(sec)) { app.notify('warning', 'آفست باید عدد باشد (ثانیه).'); return; }
    busy = deviceId;
    await app.hostConfirmMatch(deviceId, Math.round(sec * 1000));
    busy = null;
  }
  function askTransfer(deviceId: string) {
    if (confirmTransfer === deviceId) {
      confirmTransfer = null;
      void app.hostTransferPropose(deviceId);
    } else {
      confirmTransfer = deviceId;
      setTimeout(() => { if (confirmTransfer === deviceId) confirmTransfer = null; }, 4000);
    }
  }
  function kick(deviceId: string) {
    if (confirmKick === deviceId) {
      confirmKick = null;
      void app.hostKick(deviceId);
    } else {
      confirmKick = deviceId;
      setTimeout(() => { if (confirmKick === deviceId) confirmKick = null; }, 3500);
    }
  }
  async function stopSession() {
    if (!confirmStop) {
      confirmStop = true;
      setTimeout(() => (confirmStop = false), 4000);
      return;
    }
    confirmStop = false;
    await app.hostStop();
  }
  async function hybridManual() {
    await app.hostStop();
    const card = await app.manualMakeCard();
    if (card) app.notify('info', 'نشست شبکه‌ای پایان یافت و کارت سینک آفلاین ساخته شد؛ آن را برای هم‌تماشا بفرستید.');
  }
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-[#e11d48]/15 text-[#fb7185]"><Radio size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">میزبانی نشست</p>
        <p class="ltr tnum text-[11px] text-slate-500">{s.sessionId}</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-5 p-4">
    <!-- Compact status -->
    <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs leading-6 text-slate-300">
      <p class="flex flex-wrap items-center gap-x-2 gap-y-1 font-medium text-slate-100">
        <span class="h-2 w-2 rounded-full {connectedGuests > 0 ? 'bg-emerald-400' : 'bg-slate-500'}"></span>
        <span>{s.statusLine ?? s.phase}</span>
        <span class="chip !py-0 text-[11px]">{connectedGuests} مهمان متصل</span>
        {#if s.degraded}<span class="chip border-amber-400/30 bg-amber-500/10 !py-0 text-[11px] text-amber-200">DEGRADED</span>{/if}
      </p>
      {#if s.net}
        <p class="mt-0.5 flex flex-wrap items-center gap-x-2 text-[11px] text-slate-500">
          <span>شبکه: {netKindLabel(s.net.kind)}</span>
          <span class="ltr tnum">· {s.net.bindIp}:{s.net.port}</span>
        </p>
      {/if}
    </div>

    {#if s.transfer}
      <div class="anim-fade rounded-xl border border-amber-400/30 bg-amber-500/10 p-3 text-xs leading-6 text-amber-100" role="status" aria-live="polite">
        {#if s.transfer.phase === 'proposed'}
          <p class="flex items-center gap-1.5 font-medium">
            <Shuffle size={14} aria-hidden="true" /> انتقال میزبانی به «{s.transfer.newHostName}» پیشنهاد شد — در انتظار پذیرش مهمان…
            {#if s.transfer.remainingMs != null}<span class="ltr tnum text-amber-200/80">({Math.ceil(s.transfer.remainingMs / 1000)}s)</span>{/if}
          </p>
          <p class="mt-0.5 text-amber-200/80">پخش موقتاً متوقف و کنترل پخش تا پاسخ مهمان قفل شده است.</p>
          {#if s.transfer.canCancel}
            <button class="btn-soft mt-2 min-h-9 !px-3 text-xs" onclick={() => app.hostTransferCancel()}>لغو انتقال</button>
          {/if}
        {:else}
          <p class="flex items-center gap-1.5 font-medium"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> انتقال میزبانی به «{s.transfer.newHostName}» در حال نهایی‌شدن…</p>
        {/if}
      </div>
    {/if}

    <!-- Invite code + copy -->
    <section>
      <div class="mb-1.5 flex items-center justify-between text-xs">
        <p class="flex items-center gap-1.5 font-semibold text-slate-200"><Send size={14} class="text-rose-300" aria-hidden="true" /> کد دعوت</p>
        {#if s.invite}
          <span class="chip !py-0 text-[11px]">اعتبار تا <span class="ltr tnum">{formatLocalClock(s.invite.expiresAtMs)}</span></span>
        {/if}
      </div>
      {#if s.invite}
        {@const inv = s.invite}
        <div class="flex items-stretch gap-2">
          <p class="ltr max-h-24 min-w-0 flex-1 select-text overflow-y-auto break-all rounded-xl border border-white/8 bg-black/50 p-3 font-mono text-[11px] leading-5 text-slate-200" dir="ltr">{inv.code}</p>
          <button class="btn-soft shrink-0 !px-3" aria-label="کپی کد دعوت" title="کپی کد دعوت" onclick={() => app.copy(inv.code, 'کد دعوت کپی شد.')}>
            <Copy size={15} aria-hidden="true" /><span class="text-xs">کپی</span>
          </button>
        </div>
      {:else}
        <div class="rounded-xl border border-dashed border-white/10 p-3 text-xs text-slate-400">دعوت‌نامهٔ فعالی وجود ندارد؛ در بخش پیشرفته یکی بسازید.</div>
      {/if}
    </section>

    <!-- Pending joining requests (actionable) -->
    {#if s.pendingGuests.length > 0}
      <section>
        <h3 class="section-title"><Users size={15} class="text-rose-300" aria-hidden="true" /> درخواست‌های ورود <span class="chip border-rose-400/30 bg-rose-500/15 text-rose-200">{s.pendingGuests.length}</span></h3>
        <div class="space-y-2">
          {#each s.pendingGuests as g (g.connId)}
            <div class="anim-pop card border-rose-400/25 p-3">
              <div class="flex items-center justify-between gap-2">
                <div class="min-w-0">
                  <p class="truncate text-sm font-medium text-white">{g.deviceName}</p>
                  <p class="text-[11px] text-slate-500">درخواست {formatAgo(snap.nowMs - g.requestedAtMs)}</p>
                </div>
                <div class="flex shrink-0 gap-1.5">
                  <button class="btn-primary min-h-9 !px-3 text-xs" onclick={() => app.hostResolveGuest(g.connId, true)}><Check size={15} aria-hidden="true" /> تأیید</button>
                  <button class="btn-danger min-h-9 !px-3 text-xs" onclick={() => app.hostResolveGuest(g.connId, false)}><X size={15} aria-hidden="true" /> رد</button>
                </div>
              </div>
            </div>
          {/each}
        </div>
      </section>
    {/if}

    <!-- Simple participants list -->
    <section>
      <h3 class="section-title"><Users size={15} class="text-rose-300" aria-hidden="true" /> اعضای نشست <span class="chip">{s.participants.length}</span></h3>
      <div class="space-y-1.5">
        {#each s.participants as p (p.deviceId)}
          {@const self = p.deviceId === snap.deviceId}
          <div class="flex items-center gap-2 rounded-xl bg-white/[0.03] px-3 py-2 text-xs text-slate-200">
            {#if p.role === 'host'}<Crown size={14} class="shrink-0 text-amber-300" aria-hidden="true" />{/if}
            <span class="min-w-0 flex-1 truncate">{p.name}{#if self} <span class="text-slate-500">(شما)</span>{/if}</span>
            {#if p.role === 'guest'}
              <span class="h-2 w-2 rounded-full {p.connected ? 'bg-emerald-400' : 'bg-slate-600'}" title={p.connected ? 'متصل' : 'قطع'}></span>
            {:else}
              <span class="text-[10px] text-slate-500">میزبان</span>
            {/if}
          </div>
        {/each}
      </div>
    </section>

    <!-- End session -->
    <section class="space-y-2 border-t border-white/8 pt-4">
      {#if s.hostMedia}
        <p class="flex items-center gap-1.5 text-[11px] text-slate-400"><Play size={12} aria-hidden="true" /> فیلم نشست: «{s.hostMedia.title}»</p>
      {:else}
        <p class="flex items-center gap-1.5 text-[11px] text-amber-200"><TriangleAlert size={13} aria-hidden="true" /> هنوز فیلمی برای نشست بارگذاری نشده است.</p>
      {/if}
      <button class="btn-danger w-full text-[13px] {confirmStop ? '!bg-rose-500/30' : ''}" onclick={stopSession}>
        <LogOut size={16} aria-hidden="true" /> {confirmStop ? 'برای پایان دوباره بزنید — همهٔ مهمان‌ها قطع می‌شوند' : 'پایان نشست میزبانی'}
      </button>
    </section>

    <AdvancedSection title="پیشرفته">
      <!-- Invite management -->
      {#if s.invite}
        {@const inv = s.invite}
        <div class="space-y-2">
          <p class="text-[11px] font-medium text-slate-300">مدیریت دعوت‌نامه</p>
          <div class="flex flex-wrap gap-2">
            <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.copy(inv.text, 'متن دعوت‌نامه کپی شد.')}><Copy size={14} aria-hidden="true" /> کپی متن کامل</button>
            <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.hostNewInvite()}><RefreshCw size={14} aria-hidden="true" /> دعوت جدید</button>
            <button class="btn-ghost min-h-9 !px-3 text-xs" onclick={() => app.hostRevokeInvites()}><Ban size={14} aria-hidden="true" /> ابطال دعوت‌های استفاده‌نشده</button>
          </div>
          <p class="text-[11px] leading-5 text-slate-500">نشانی‌ها: <span class="ltr">{inv.addresses.map((a) => `${a}:${inv.port}`).join(' · ')}</span></p>
          <p class="text-[11px] leading-5 text-slate-500">دعوت‌نامه یک‌بارمصرف است؛ هر مهمان جدید تا زمانی که شما تأیید نکنید در حالت «در انتظار» می‌ماند.</p>
        </div>
      {/if}

      <!-- Control requests -->
      {#if s.controlRequests.length > 0}
        <div class="space-y-2">
          <p class="flex items-center gap-1.5 text-[11px] font-medium text-amber-200"><Hand size={13} aria-hidden="true" /> درخواست کنترل</p>
          {#each s.controlRequests as c (c.deviceId)}
            <div class="card flex items-center justify-between gap-2 p-2.5">
              <p class="truncate text-xs text-slate-100">«{c.name}» درخواست کنترل پخش دارد.</p>
              <div class="flex shrink-0 gap-1.5">
                <button class="btn-primary min-h-8 !px-2.5 text-[11px]" onclick={() => app.hostGrantControl(c.deviceId, true)}><Check size={13} aria-hidden="true" /> دادن کنترل</button>
                <button class="btn-ghost min-h-8 !px-2.5 text-[11px]" onclick={() => app.hostGrantControl(c.deviceId, false)}>رد</button>
              </div>
            </div>
          {/each}
        </div>
      {/if}

      <!-- Per-guest technical controls -->
      {#each s.participants.filter((p) => p.role === 'guest') as p (p.deviceId)}
        <div class="card space-y-2 p-3 text-[11px] leading-5">
          <p class="flex items-center gap-1.5 text-xs font-medium text-slate-100">
            <span class="truncate">{p.name}</span>
            <span class="h-2 w-2 rounded-full {p.connected ? 'bg-emerald-400' : 'bg-slate-600'}"></span>
            {#if p.lastSeenMs != null && p.connected}<span class="text-slate-500">· {formatAgo(p.lastSeenMs)}</span>{/if}
          </p>
          <div class="rounded-lg bg-white/[0.03] p-2.5">
            <div class="flex flex-wrap items-center gap-1.5">
              {#if p.matchState === 'compatible' || p.matchState === 'confirmed'}
                <CircleCheck size={14} class="text-emerald-400" aria-hidden="true" /><span class="text-emerald-200">{p.matchState === 'confirmed' ? 'تأیید دستی شما' : 'فیلم تطبیق داده شد'}</span>
              {:else if p.matchState === 'incompatible'}
                <TriangleAlert size={14} class="text-rose-400" aria-hidden="true" /><span class="text-rose-200">فیلم ناسازگار / نسخهٔ متفاوت</span>
              {:else if p.matchState === 'needs_confirmation'}
                <TriangleAlert size={14} class="text-amber-300" aria-hidden="true" /><span class="text-amber-200">نیازمند تأیید دستی</span>
              {:else}
                <Clock size={14} class="text-slate-400" aria-hidden="true" /><span class="text-slate-400">در انتظار گزارش فیلم مهمان…</span>
              {/if}
              {#if p.matchResult}
                <span class="text-slate-400">· {matchStatusLabel(p.matchResult.status)} (امتیاز {p.matchResult.score}٪)</span>
              {/if}
            </div>
            {#if p.matchResult}
              {#if p.matchResult.warnings.length}
                <p class="mt-1 text-slate-500">هشدار کیفیت (غیرمسدودکننده): {p.matchResult.warnings.map(matchWarningLabel).join('، ')}</p>
              {/if}
              {#if p.matchResult.reasons.length}
                <p class="mt-0.5 text-slate-500">{p.matchResult.reasons.join(' · ')}</p>
              {/if}
            {/if}
            {#if p.matchState !== 'compatible' && p.matchState !== 'confirmed'}
              <div class="mt-2 flex flex-wrap items-center gap-1.5">
                <label class="text-slate-400" for={`off-${p.deviceId}`}>آفست دستی (ثانیه):</label>
                <input id={`off-${p.deviceId}`} class="input ltr tnum !min-h-8 !w-24 !px-2 text-center text-xs" dir="ltr" inputmode="decimal"
                  placeholder={defaultOffsetSec(p.deviceId)} value={offsetDrafts[p.deviceId] ?? defaultOffsetSec(p.deviceId)}
                  oninput={(e) => (offsetDrafts[p.deviceId] = (e.currentTarget as HTMLInputElement).value)} />
                <button class="btn-soft min-h-8 !px-2.5 text-[11px]" disabled={busy === p.deviceId || p.matchState === 'unknown'} onclick={() => confirmMatch(p.deviceId)}>
                  <Check size={13} aria-hidden="true" /> تأیید تطبیق با این آفست
                </button>
                {#if p.offsetMs !== 0}<span class="ltr tnum text-slate-500">فعلی: {(p.offsetMs / 1000).toFixed(3)}s</span>{/if}
              </div>
            {:else if p.offsetMs !== 0}
              <p class="mt-1 ltr tnum text-slate-500">آفست تأییدشده: {(p.offsetMs / 1000).toFixed(3)} s</p>
            {/if}
          </div>
          {#if p.estimatedPositionMs != null}
            <div class="flex flex-wrap items-center gap-1.5 text-slate-400">
              <span class="chip !py-0.5 ltr tnum" title="موقعیت تخمینی مهمان در همین لحظه">{formatTime(p.estimatedPositionMs)}</span>
              {#if p.driftMs != null}
                <span class="chip !py-0.5 ltr tnum {Math.abs(p.driftMs) < 150 ? 'border-emerald-400/25 text-emerald-200' : Math.abs(p.driftMs) < 800 ? 'border-amber-400/25 text-amber-200' : 'border-rose-400/30 text-rose-200'}">{formatSignedMs(p.driftMs)}</span>
              {/if}
              {#if p.telemetryBuffering}<span class="chip !py-0.5 border-amber-400/25 text-amber-200">در حال بافرینگ</span>{/if}
              {#if p.telemetryHwdec}<span class="chip !py-0.5 ltr">{p.telemetryHwdec}</span>{/if}
              {#if p.telemetryDroppedFrames}<span class="chip !py-0.5 ltr tnum">drop {p.telemetryDroppedFrames}</span>{/if}
            </div>
          {/if}
          {#if s.controlMode === 'request_control' && p.connected}
            <div class="flex items-center justify-between">
              <span class="text-slate-400">کنترل پخش: {p.controlGranted ? 'داده شده' : 'داده نشده'}</span>
              <button class="btn-ghost min-h-8 !px-2.5 text-[11px]" onclick={() => app.hostGrantControl(p.deviceId, !p.controlGranted)}>{p.controlGranted ? 'لغو کنترل' : 'دادن کنترل'}</button>
            </div>
          {/if}
          <div class="flex flex-wrap gap-1.5">
            {#if !s.transfer && p.connected}
              <button class="btn-ghost min-h-8 !px-2.5 text-[11px] {confirmTransfer === p.deviceId ? '!bg-amber-500/20 !text-amber-100' : ''}" onclick={() => askTransfer(p.deviceId)} aria-label="انتقال میزبانی به {p.name}">
                {confirmTransfer === p.deviceId ? 'مطمئنید؟ انتقال' : 'انتقال میزبانی'} <Shuffle size={13} aria-hidden="true" />
              </button>
            {/if}
            <button class="btn-ghost min-h-8 !px-2.5 text-[11px] {confirmKick === p.deviceId ? '!bg-rose-500/20 !text-rose-200' : ''}" onclick={() => kick(p.deviceId)} disabled={!p.connected && confirmKick !== p.deviceId}>
              {confirmKick === p.deviceId ? 'مطمئنید؟ حذف' : 'حذف مهمان'} <UserX size={13} aria-hidden="true" />
            </button>
          </div>
        </div>
      {/each}

      <!-- Control mode / buffering -->
      <div>
        <p class="label">حالت کنترل</p>
        <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="حالت کنترل">
          {#each modes as m}
            <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] leading-5 transition-colors {s.controlMode === m.v ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
              role="radio" aria-checked={s.controlMode === m.v} onclick={() => app.hostSetControlMode(m.v)}>
              <span class="block font-medium">{m.label}</span>
              <span class="block text-slate-400">{m.hint}</span>
            </button>
          {/each}
        </div>
        <p class="label mt-3">سیاست بافرینگ</p>
        <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="سیاست بافرینگ">
          <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] leading-5 {s.bufferingPolicy === 'strict' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
            role="radio" aria-checked={s.bufferingPolicy === 'strict'} onclick={() => app.hostSetBufferingPolicy('strict')}>
            <span class="block font-medium">سخت‌گیرانه (Strict)</span>
            <span class="block text-slate-400">بافر یک دستگاه همه را متوقف می‌کند؛ ادامه با سد آمادگی.</span>
          </button>
          <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] leading-5 {s.bufferingPolicy === 'independent' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
            role="radio" aria-checked={s.bufferingPolicy === 'independent'} onclick={() => app.hostSetBufferingPolicy('independent')}>
            <span class="block font-medium">مستقل (Independent)</span>
            <span class="block text-slate-400">بقیه ادامه می‌دهند؛ دستگاه کند خودش را به خط زمانی می‌رساند.</span>
          </button>
        </div>
        <p class="mt-2 text-[11px] leading-5 text-slate-500">حالت فعلی: {controlModeLabel(s.controlMode)}</p>
      </div>

      <!-- Sync detail -->
      <div>
        <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><Timer size={13} aria-hidden="true" /> وضعیت هم‌گام‌سازی</p>
        <div class="mt-1.5 grid grid-cols-2 gap-2 text-[11px]">
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">موقعیت پیش‌بینی‌شده</span><span class="ltr tnum text-slate-100">{formatTime(s.predictedPositionMs)}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">سرعت پایه / مؤثر</span><span class="ltr tnum text-slate-100">{s.baseRate.toFixed(2)}× / {s.effectiveRate.toFixed(3)}×</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">رانش این دستگاه</span><span class="ltr tnum text-slate-100">{s.driftMs != null ? formatSignedMs(s.driftMs, 1) : '— (اندازه‌گیری نشده)'}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">اصلاح سرعت (Soft)</span><span class="ltr tnum text-slate-100">{(s.rateCorrection * 100).toFixed(3)}٪</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">RTT / Jitter</span><span class="ltr tnum text-slate-100">{s.rttMs.toFixed(0)} / {s.jitterMs.toFixed(0)} ms</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">عدم قطعیت</span><span class="ltr tnum text-slate-100">±{s.uncertaintyMs.toFixed(0)} ms</span></div>
        </div>
        {#if s.barrier}
          <div class="mt-2 rounded-xl border border-rose-400/25 bg-rose-500/5 p-2.5 text-[11px] leading-5">
            <p class="flex items-center gap-1.5 text-rose-100"><LoaderCircle size={13} class="anim-spin" aria-hidden="true" /> آماده‌سازی برای «{actionLabel(s.barrier.action)}» روی موقعیت <span class="ltr tnum">{formatTime(s.barrier.targetPositionMs)}</span></p>
            <p class="mt-1 text-slate-300">آماده: {s.barrier.ready.map(nameOf).join('، ') || '—'}</p>
            <p class="text-slate-400">در انتظار: {s.barrier.missing.map(nameOf).join('، ') || '—'}</p>
          </div>
        {/if}
        {#if s.countdown}
          <div class="mt-2 rounded-xl border border-rose-400/30 bg-rose-500/10 p-2.5 text-[11px] leading-5 text-rose-100">
            <p class="flex items-center gap-1.5 font-medium"><Clock size={13} aria-hidden="true" /> {actionLabel(s.countdown.action)} در <span class="ltr tnum">{formatCountdown(s.countdown.remainingMs)}</span></p>
            {#if s.countdown.byName}<p class="text-rose-200/80">به درخواست {s.countdown.byName}</p>{/if}
          </div>
        {/if}
        {#if s.state}
          <p class="mt-2 text-[11px] text-slate-500">وضعیت مرجع: <span class="ltr">{s.state.phase}</span> · نسخهٔ <span class="ltr tnum">r{s.state.stateRevision}</span> · رسانه <span class="ltr tnum">m{s.mediaRevision}</span>
            {#if s.state.pauseReason} · دلیل توقف: {s.state.pauseReason.byName ? `درخواست ${s.state.pauseReason.byName}` : s.state.pauseReason.reason}{/if}
          </p>
        {/if}
      </div>

      <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-[11px] leading-6 text-slate-400">
        <p class="flex items-center gap-1.5 text-slate-200"><ShieldCheck size={13} aria-hidden="true" /> امنیت</p>
        <p>• سرور فقط روی نشانی خصوصی انتخاب‌شده Bind شده است — بدون Bind عمومی یا Funnel.</p>
        <p>• توکن‌ها فقط در حافظه می‌مانند و در لاگ ثبت نمی‌شوند.</p>
      </div>

      <button class="btn-soft w-full text-[13px]" onclick={hybridManual}><Shuffle size={16} aria-hidden="true" /> پایان نشست و ادامه با هم‌ترازی دستی (Hybrid)</button>
    </AdvancedSection>
  </div>
</div>

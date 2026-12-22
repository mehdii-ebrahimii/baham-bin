<script lang="ts">
  import {
    X, Timer, Copy, FolderOpen, Play, Pause, RotateCcw, CalendarClock, CheckCircle2, TriangleAlert, LoaderCircle,
    Clock, CircleCheck, CircleX, Send, RefreshCw, Hourglass, PlayCircle,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatCountdown, formatLocalClock, formatSignedMs, formatTime, formatLocalDateTime } from '../lib/format';
  import AdvancedSection from './AdvancedSection.svelte';

  const snap = $derived(app.snapshot!);
  const m = $derived(snap.manual);
  const contract = $derived(m.contract);
  const active = $derived(app.mode === 'manual_sync' && contract != null);
  const busyNet = $derived(app.mode === 'host' || app.mode === 'guest');

  let posInput = $state('');
  let startIn = $state(25);
  let titleInput = $state('');
  let codeInput = $state('');
  let rate = $state(1);
  let startClock = $state('');
  let confirmCancel = $state(false);
  let submitting = $state(false);

  function toTimecode(ms: number | null | undefined): string {
    if (ms == null) return '00:00:00';
    const total = Math.floor(Math.max(0, ms) / 1000);
    const h = Math.floor(total / 3600);
    const mi = Math.floor((total % 3600) / 60);
    const s = total % 60;
    return `${String(h).padStart(2, '0')}:${String(mi).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
  }
  function parseTimecode(text: string): number | null {
    const parts = text.trim().split(':').map((p) => Number(p));
    if (parts.some((n) => !isFinite(n) || n < 0) || parts.length === 0 || parts.length > 3) return null;
    let sec = 0;
    for (const p of parts) sec = sec * 60 + p;
    return Math.round(sec * 1000);
  }

  $effect(() => {
    const c = contract;
    if (c) {
      posInput = toTimecode(c.positionMs);
      rate = c.rate;
      titleInput = c.title;
      const d = new Date(c.startAtUtcMs);
      startClock = `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}:${String(d.getSeconds()).padStart(2, '0')}`;
    }
  });
  $effect(() => {
    if (!active) {
      posInput = toTimecode(app.positionMs);
      titleInput = app.media?.title ?? '';
      rate = snap.prefs.rate;
    }
  });

  async function createCardQuick() {
    if (!app.mediaLoaded) { app.notify('warning', 'ابتدا فیلم را باز کنید.'); return; }
    submitting = true;
    await app.manualMakeCard(null, startIn * 1000, titleInput || undefined);
    submitting = false;
  }
  async function createCard() {
    const pos = parseTimecode(posInput);
    if (pos == null) { app.notify('warning', 'موقعیت را به شکل HH:MM:SS وارد کنید.'); return; }
    submitting = true;
    await app.manualMakeCard(pos, startIn * 1000, titleInput || undefined);
    submitting = false;
  }
  async function applyCode() {
    if (!codeInput.trim()) { app.notify('warning', 'کد یا متن کارت سینک را جای‌گذاری کنید.'); return; }
    submitting = true;
    await app.manualApplyCard(codeInput);
    submitting = false;
  }
  async function updateContract() {
    const pos = parseTimecode(posInput);
    if (pos == null) { app.notify('warning', 'موقعیت را به شکل HH:MM:SS وارد کنید.'); return; }
    await app.manualUpdateAndRefresh(pos, rate);
    app.notify('success', 'قرارداد به‌روزرسانی شد؛ کد سینک جدید ساخته شد.');
  }
  async function applyStartTime() {
    const m2 = /^(\d{2}):(\d{2})(?::(\d{2}))?$/.exec(startClock.trim());
    if (!m2) { app.notify('warning', 'زمان شروع را به شکل HH:MM:SS وارد کنید.'); return; }
    const now = new Date(snap.nowMs);
    const target = new Date(now.getFullYear(), now.getMonth(), now.getDate(), Number(m2[1]), Number(m2[2]), Number(m2[3] ?? 0), 0);
    let utc = target.getTime();
    if (utc <= snap.nowMs + 1500) utc += 24 * 3600 * 1000;
    await app.manualRescheduleAndRefresh(utc);
    app.notify('success', `زمان شروع روی ${formatLocalClock(utc)} تنظیم شد؛ کارت سینک جدید را دوباره بفرستید.`);
  }
  async function shiftStart(deltaMs: number | null) {
    const cur = m.startAtUtcMs ?? snap.nowMs;
    const next = deltaMs == null ? snap.nowMs + snap.prefs.manualLeadMs : cur + deltaMs;
    await app.manualRescheduleAndRefresh(next);
  }
  async function cancelManual() {
    if (!confirmCancel) {
      confirmCancel = true;
      setTimeout(() => (confirmCancel = false), 3500);
      return;
    }
    confirmCancel = false;
    await app.manualCancel();
  }
  const stateTone = $derived.by(() => {
    switch (m.state) {
      case 'armed': return 'border-violet-400/30 bg-violet-500/8';
      case 'running': return 'border-emerald-400/25 bg-emerald-500/8';
      case 'missed': return 'border-amber-400/30 bg-amber-500/8';
      case 'suspended': return 'border-amber-400/30 bg-amber-500/8';
      default: return 'border-white/10 bg-white/[0.03]';
    }
  });
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-violet-500/15 text-violet-300"><Timer size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">سینک دستی</p>
        <p class="text-[11px] text-slate-500">آفلاین • بدون اتصال شبکه</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-5 p-4">
    {#if busyNet}
      <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs leading-6 text-slate-300">
        در حال حاضر در یک نشست شبکه‌ای هستید. برای سینک دستی، ابتدا نشست را ببندید.
      </div>
    {:else if !active}
      <!-- No contract yet: quick create / apply -->
      <section class="space-y-3">
        {#if app.mediaLoaded}
          <p class="text-xs leading-6 text-slate-400">فیلم فعلی: <span class="font-medium text-slate-100">«{app.media?.title}»</span></p>
          <button class="btn-primary w-full text-sm" disabled={submitting} onclick={createCardQuick}>
            <Timer size={16} aria-hidden="true" /> ساخت کد سینک
          </button>
          <p class="text-[11px] leading-5 text-slate-500">از موقعیت فعلی پخش و شروع تا {startIn} ثانیهٔ دیگر.</p>
        {:else}
          <div class="rounded-xl border border-dashed border-white/10 p-3 text-xs leading-6 text-slate-400">
            برای ساخت کد سینک، ابتدا فیلم را باز کنید.
            <button class="btn-soft mt-2 min-h-9 w-full !px-3 text-xs" onclick={() => app.openFiles()}><FolderOpen size={15} aria-hidden="true" /> باز کردن فیلم</button>
          </div>
        {/if}
        <div class="flex items-center gap-2 text-[10px] text-slate-600"><span class="h-px flex-1 bg-white/8"></span>یا کد آماده را اعمال کنید<span class="h-px flex-1 bg-white/8"></span></div>
        <textarea class="input ltr min-h-24 resize-y py-2 font-mono text-[11px] leading-5" dir="ltr" spellcheck="false" aria-label="کد سینک" placeholder="کد سینک (BBMS1.…)" bind:value={codeInput}></textarea>
        <button class="btn-primary w-full text-sm" disabled={submitting} onclick={applyCode}><CheckCircle2 size={16} aria-hidden="true" /> اعمال و آماده‌سازی</button>
        <p class="text-[11px] leading-5 text-slate-500">ابتدا فیلم قرارداد را باز کنید؛ سپس کد را اعمال کنید.</p>
      </section>

      <AdvancedSection title="پیشرفته">
        <div class="space-y-3">
          <p class="text-[11px] font-medium text-slate-300">ساخت کارت با موقعیت و زمان دقیق</p>
          <div class="grid grid-cols-2 gap-2.5">
            <div>
              <label class="label" for="mc-pos">موقعیت شروع (HH:MM:SS)</label>
              <input id="mc-pos" class="input ltr tnum text-center" dir="ltr" value={posInput} oninput={(e) => (posInput = (e.currentTarget as HTMLInputElement).value)} />
            </div>
            <div>
              <label class="label" for="mc-lead">شروع تا (ثانیه)</label>
              <input id="mc-lead" class="input ltr tnum text-center" dir="ltr" type="number" min="2" max="3600" bind:value={startIn} />
            </div>
          </div>
          <div>
            <label class="label" for="mc-title">عنوان روی کارت (اختیاری)</label>
            <input id="mc-title" class="input" maxlength="80" value={titleInput} oninput={(e) => (titleInput = (e.currentTarget as HTMLInputElement).value)} />
          </div>
          <button class="btn-soft min-h-10 w-full text-xs" disabled={submitting || !app.mediaLoaded} onclick={createCard}><Timer size={15} aria-hidden="true" /> ساخت کارت با این موقعیت</button>
          <p class="text-[11px] leading-5 text-slate-500">کارت سینک شامل عنوان، موقعیت، زمان مطلق شروع (UTC) و سرعت است — نه مسیر فایل، نه لینک و نه توکن.</p>
        </div>
      </AdvancedSection>
    {:else if contract}
      <!-- Active contract -->
      {@const tl = m.state === 'armed'}
      <section class="anim-fade rounded-2xl border p-4 text-center {stateTone}">
        {#if m.state === 'armed'}
          <p class="flex items-center justify-center gap-1.5 text-xs text-violet-200"><Hourglass size={14} aria-hidden="true" /> شروع هم‌زمان در</p>
          <p class="ltr tnum mt-1 text-5xl font-bold tracking-tight text-white">{formatCountdown(m.remainingMs)}</p>
          <p class="mt-1 text-[11px] text-slate-400">ساعت محلی <span class="ltr tnum">{formatLocalClock(m.startAtUtcMs ?? 0)}</span></p>
          <div class="mt-3 flex items-center justify-center gap-1.5 text-xs {m.prepReady ? 'text-emerald-300' : 'text-amber-200'}">
            {#if m.prepReady}<CircleCheck size={15} aria-hidden="true" />{:else}<LoaderCircle size={15} class="anim-spin" aria-hidden="true" />{/if}
            آماده‌سازی: {m.prepDetail || (m.prepReady ? 'آماده' : 'در حال بررسی…')}
          </div>
        {:else if m.state === 'running'}
          <p class="flex items-center justify-center gap-1.5 text-xs text-emerald-200"><Play size={14} aria-hidden="true" /> خط زمانی قرارداد فعال است</p>
          <p class="ltr tnum mt-1 text-4xl font-bold tracking-tight text-white">{formatTime(m.expectedPositionMs ?? 0)}</p>
          <div class="mt-3 flex flex-wrap items-center justify-center gap-1.5 text-[11px]">
            {#if m.driftMs != null}
              <span class="chip ltr tnum {Math.abs(m.driftMs) <= snap.prefs.deadbandMs ? 'border-emerald-400/30 text-emerald-200' : Math.abs(m.driftMs) < snap.prefs.softMaxMs ? 'border-amber-400/30 text-amber-200' : 'border-rose-400/30 text-rose-200'}">
                drift {formatSignedMs(m.driftMs, 1)}
              </span>
            {:else}
              <span class="chip">در حال اندازه‌گیری رانش…</span>
            {/if}
            {#if m.lateByMs > 1500}<span class="chip ltr tnum">پیوستن با تأخیر {formatTime(m.lateByMs)}</span>{/if}
          </div>
        {:else if m.state === 'missed'}
          <p class="flex items-center justify-center gap-1.5 text-xs text-amber-200"><TriangleAlert size={14} aria-hidden="true" /> زمان شروع قرارداد گذشته است</p>
          <p class="ltr tnum mt-1 text-3xl font-bold text-white">{formatTime(m.lateByMs)}</p>
          <p class="text-[11px] text-slate-400">می‌توانید با جبران زمانی آفلاین بپیوندید یا زمان شروع را در بخش پیشرفته تغییر دهید.</p>
          {#if !m.prepReady}<p class="mt-1.5 text-[11px] text-amber-200">آماده‌سازی: {m.prepDetail || '—'}</p>{/if}
        {:else if m.state === 'suspended'}
          <p class="flex items-center justify-center gap-1.5 text-xs text-amber-200"><Pause size={14} aria-hidden="true" /> هم‌ترازی معلق است</p>
          <p class="mt-1 text-xs leading-6 text-slate-300">{m.suspendedReason ?? 'کنترل پخش به‌صورت دستی تغییر کرد.'}</p>
        {:else if m.state === 'finished'}
          <p class="flex items-center justify-center gap-1.5 text-xs text-slate-200"><CheckCircle2 size={14} aria-hidden="true" /> فیلم به پایان رسید</p>
        {/if}
      </section>

      <div class="flex flex-wrap gap-2">
        {#if m.state === 'missed'}
          <button class="btn-primary min-h-10 flex-1 text-xs" onclick={() => app.manualJoinLate()}><PlayCircle size={15} aria-hidden="true" /> پیوستن با جبران زمانی</button>
        {:else if m.state === 'armed'}
          <button class="btn-soft min-h-10 flex-1 text-xs" onclick={() => app.manualJoinLate()}><PlayCircle size={15} aria-hidden="true" /> شروع زودتر (با جبران)</button>
        {:else if m.state === 'suspended'}
          <button class="btn-primary min-h-10 flex-1 text-xs" onclick={() => app.manualResume()}><RotateCcw size={15} aria-hidden="true" /> ادامهٔ هم‌ترازی</button>
        {/if}
        {#if m.state !== 'finished'}
          <button class="btn-danger min-h-10 text-xs {confirmCancel ? '!bg-rose-500/30' : ''} {m.state === 'missed' || m.state === 'armed' || m.state === 'suspended' ? 'flex-1' : 'w-full'}" onclick={cancelManual}>
            <CircleX size={15} aria-hidden="true" /> {confirmCancel ? 'برای لغو دوباره بزنید' : 'لغو سینک دستی'}
          </button>
        {/if}
      </div>

      <!-- Sync code + copy -->
      <section>
        <h3 class="section-title"><Send size={15} class="text-violet-300" aria-hidden="true" /> کد سینک</h3>
        {#if app.card}
          {@const card = app.card}
          <div class="flex items-stretch gap-2">
            <p class="ltr max-h-24 min-w-0 flex-1 select-text overflow-y-auto break-all rounded-xl border border-white/8 bg-black/50 p-3 font-mono text-[11px] leading-5 text-slate-200" dir="ltr">{card.code}</p>
            <button class="btn-soft shrink-0 !px-3" aria-label="کپی کد سینک" title="کپی کد سینک" onclick={() => app.copy(card.code, 'کد سینک کپی شد.')}>
              <Copy size={15} aria-hidden="true" /><span class="text-xs">کپی</span>
            </button>
          </div>
        {:else}
          <button class="btn-soft w-full min-h-10 text-xs" onclick={() => app.refreshCard()}><RefreshCw size={15} aria-hidden="true" /> نمایش کد سینک</button>
        {/if}
      </section>

      {#if m.clockJumpWarning}
        <p class="rounded-lg border border-amber-400/25 bg-amber-500/10 p-2 text-[11px] leading-5 text-amber-100">{m.clockJumpWarning}</p>
      {/if}

      <AdvancedSection title="پیشرفته">
        <!-- Contract details -->
        <div>
          <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><CalendarClock size={13} aria-hidden="true" /> قرارداد زمانی</p>
          <div class="mt-1.5 grid grid-cols-2 gap-2 text-[11px]">
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">عنوان</span><span class="line-clamp-1 text-slate-100">{contract.title || '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">شروع (محلی)</span><span class="ltr tnum text-slate-100">{formatLocalClock(contract.startAtUtcMs)}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">موقعیت شروع</span><span class="ltr tnum text-slate-100">{formatTime(contract.positionMs)}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">سرعت</span><span class="ltr tnum text-slate-100">{contract.rate}×</span></div>
            <div class="col-span-2 rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">شروع (UTC — مبنای قرارداد)</span><span class="ltr tnum text-slate-100">{formatLocalDateTime(contract.startAtUtcMs)} · {new Date(contract.startAtUtcMs).toISOString()}</span></div>
          </div>
        </div>

        {#if m.state !== 'running' && m.state !== 'finished'}
          <div class="card space-y-3 p-3.5">
            <p class="text-xs font-medium text-slate-200">ویرایش قرارداد (پیش از شروع)</p>
            <div class="grid grid-cols-2 gap-2.5">
              <div>
                <label class="label" for="me-pos">موقعیت (HH:MM:SS)</label>
                <input id="me-pos" class="input ltr tnum text-center" dir="ltr" value={posInput} oninput={(e) => (posInput = (e.currentTarget as HTMLInputElement).value)} />
              </div>
              <div>
                <label class="label" for="me-rate">سرعت</label>
                <select id="me-rate" class="input ltr tnum" dir="ltr" bind:value={rate}>
                  {#each [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2] as r}<option value={r}>{r}×</option>{/each}
                </select>
              </div>
            </div>
            <button class="btn-soft min-h-10 w-full text-xs" onclick={updateContract}><CheckCircle2 size={15} aria-hidden="true" /> به‌روزرسانی موقعیت/سرعت و ساخت کد جدید</button>
          </div>
        {/if}

        {#if m.state !== 'finished'}
          <div class="card space-y-3 p-3.5">
            <p class="text-xs font-medium text-slate-200">تغییر زمان شروع</p>
            <div class="flex flex-wrap gap-1.5">
              <button class="btn-soft min-h-9 !px-2.5 text-[11px]" onclick={() => shiftStart(10000)}><span class="ltr">+10s</span></button>
              <button class="btn-soft min-h-9 !px-2.5 text-[11px]" onclick={() => shiftStart(30000)}><span class="ltr">+30s</span></button>
              <button class="btn-soft min-h-9 !px-2.5 text-[11px]" onclick={() => shiftStart(60000)}><span class="ltr">+1min</span></button>
              <button class="btn-soft min-h-9 !px-2.5 text-[11px]" onclick={() => shiftStart(-10000)}><span class="ltr">−10s</span></button>
              <button class="btn-soft min-h-9 !px-2.5 text-[11px]" onclick={() => shiftStart(null)}>از اکنون + {Math.round(snap.prefs.manualLeadMs / 1000)}s</button>
            </div>
            <div class="flex flex-wrap gap-2">
              <div class="flex-1">
                <label class="label" for="me-start">ساعت محلی شروع (HH:MM:SS)</label>
                <input id="me-start" class="input ltr tnum text-center" dir="ltr" type="time" step="1" bind:value={startClock} />
              </div>
              <button class="btn-soft min-h-11 self-end text-xs" onclick={applyStartTime}><CalendarClock size={15} aria-hidden="true" /> تنظیم زمان</button>
            </div>
            <p class="text-[11px] leading-5 text-slate-500">پس از تغییر زمان، کارت سینک جدید را دوباره بفرستید.</p>
          </div>
        {/if}

        <!-- Card actions -->
        <div class="flex flex-wrap gap-2">
          {#if app.card}
            <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.copy(app.card!.text, 'متن کارت سینک کپی شد.')}><Copy size={14} aria-hidden="true" /> کپی متن کامل کارت</button>
          {/if}
          <button class="btn-ghost min-h-9 !px-3 text-xs" onclick={() => app.refreshCard()}><RefreshCw size={14} aria-hidden="true" /> بازسازی کد</button>
        </div>

        <!-- Diagnostics details -->
        <div>
          <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><Clock size={13} aria-hidden="true" /> جزئیات هم‌ترازی آفلاین</p>
          <div class="mt-1.5 grid grid-cols-2 gap-2 text-[11px]">
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">موقعیت مورد انتظار قرارداد</span><span class="ltr tnum text-slate-100">{m.expectedPositionMs != null ? formatTime(m.expectedPositionMs) : '— (پیش از شروع)'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">موقعیت واقعی پخش‌کننده</span><span class="ltr tnum text-slate-100">{formatTime(app.status?.positionMs ?? 0)}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">رانش (واقعی − انتظار)</span><span class="ltr tnum text-slate-100">{m.driftMs != null ? formatSignedMs(m.driftMs, 1) : '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">آفست دستی قرارداد</span><span class="ltr tnum text-slate-100">{formatSignedMs(snap.prefs.manualOffsetMs, 0)}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">اصلاح نرم سرعت</span><span class="ltr tnum text-slate-100">{(m.rateCorrection * 100).toFixed(3)}٪</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">مهلت مرده / نرم</span><span class="ltr tnum text-slate-100">{snap.prefs.deadbandMs} / {snap.prefs.softMaxMs} ms</span></div>
          </div>
          <p class="mt-2 text-[11px] leading-5 text-slate-500">
            در این حالت هیچ داده‌ای بین دستگاه‌ها رد و بدل نمی‌شود؛ فقط ساعت سیستم شما باید تقریباً دقیق باشد (NTP). «هم‌زمان‌شده» فقط وقتی نمایش داده می‌شود که رانش واقعاً اندازه‌گیری شده باشد.
          </p>
        </div>
      </AdvancedSection>
    {/if}
  </div>
</div>

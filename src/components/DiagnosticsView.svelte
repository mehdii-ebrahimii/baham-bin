<script lang="ts">
  import { onMount } from 'svelte';
  import {
    ArrowRight, RefreshCw, Copy, Download, Activity, Wifi, Timer, ShieldCheck, Cpu, Users, Network, TriangleAlert,
    CircleCheck, Info, LoaderCircle, RadioTower, Gauge, Clock,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { pickSavePath } from '../lib/api';
  import {
    formatAgo, formatSignedMs, formatTime, formatLocalClock, formatLocalDateTime, hwdecLabel,
  } from '../lib/format';
  import Chart from './Chart.svelte';

  onMount(() => {
    void app.refreshDiag();
    void app.refreshNetwork();
  });

  const d = $derived(app.diag);
  const ping = $derived(app.ping);
  const snap = $derived(app.snapshot);

  function connLabel(code: string): string {
    switch (code) {
      case 'offline_solo': return 'آفلاین (حالت تنها)';
      case 'offline_manual_sync': return 'آفلاین (هم‌ترازی دستی)';
      case 'host_listening': return 'میزبان — در انتظار مهمان';
      case 'host_with_guests': return 'میزبان — مهمان متصل است';
      case 'connected': return 'متصل به میزبان';
      case 'pending_approval': return 'در انتظار تأیید میزبان';
      case 'reconnecting': return 'اتصال مجدد…';
      case 'connecting': return 'در حال اتصال…';
      default: return code;
    }
  }
  function routeLabel(r: string | null | undefined): string {
    switch (r) {
      case 'direct': return 'مستقیم (Direct)';
      case 'relay': return 'از طریق رله (Relay/DERP)';
      default: return 'نامشخص';
    }
  }
  function tailscaleLabel(state: string | null | undefined): string {
    switch (state) {
      case 'running': return 'متصل';
      case 'not_installed': return 'نصب نیست';
      case 'not_running': return 'در حال اجرا نیست';
      case 'needs_login': return 'وارد حساب نشده';
      default: return 'نامشخص';
    }
  }
  async function saveExport() {
    try {
      const path = await pickSavePath('baham-bin-diagnostics.txt');
      if (path) await app.exportDiagToFile(path);
    } catch (e) { app.fail(e); }
  }
  const ts = $derived(d?.tailscale ?? app.net?.tailscale ?? snap?.tailscale ?? null);
  const pingTarget = $derived.by(() => {
    const p = d?.peer && d.peer.trim() ? d.peer.trim() : null;
    // Prefer a connected Tailscale peer's MagicDNS/name.
    const dev = ts?.devices.find((x) => !x.isSelf && x.online && d?.peer && (x.name === d.peer));
    return dev?.dnsName || dev?.name || p;
  });
</script>

<div class="h-full overflow-y-auto">
  <div class="mx-auto max-w-6xl px-5 pb-14 pt-5 sm:px-8">
    <header class="mb-6 flex flex-wrap items-center justify-between gap-3">
      <div class="flex items-center gap-3">
        <button class="icon-btn" aria-label="بازگشت" onclick={() => app.setView(app.mediaLoaded ? 'player' : 'home')}><ArrowRight size={19} aria-hidden="true" /></button>
        <div>
          <h1 class="flex items-center gap-2 text-lg font-bold text-white"><Activity size={19} class="text-rose-300" aria-hidden="true" /> تشخیص هم‌گام‌سازی</h1>
          <p class="text-xs text-slate-400">همهٔ اعداد از اندازه‌گیری واقعی موتور و شبکه می‌آیند — هیچ مقدار ساختگی نمایش داده نمی‌شود.</p>
        </div>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <button class="btn-soft min-h-10 text-xs" onclick={() => app.refreshDiag()}><RefreshCw size={15} aria-hidden="true" /> تازه‌سازی</button>
        <button class="btn-soft min-h-10 text-xs" onclick={() => app.copyDiag()}><Copy size={15} aria-hidden="true" /> کپی خروجی پاک‌سازی‌شده</button>
        <button class="btn-soft min-h-10 text-xs" onclick={saveExport}><Download size={15} aria-hidden="true" /> ذخیره در فایل…</button>
      </div>
    </header>

    {#if !d}
      <div class="card flex items-center justify-center gap-2 p-10 text-sm text-slate-400"><LoaderCircle size={18} class="anim-spin" aria-hidden="true" /> در حال خواندن داده‌های تشخیصی…</div>
    {:else}
      <!-- Connection & clock -->
      <section class="mb-5 grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">وضعیت اتصال</p>
          <p class="mt-1 flex items-center gap-1.5 text-sm font-medium text-white"><Wifi size={15} class="text-rose-300" aria-hidden="true" /> {connLabel(d.connectionStatus)}</p>
          <p class="mt-1 text-[11px] text-slate-500">مرحلهٔ نشست: <span class="ltr">{d.sessionPhase}</span> · پخش‌کننده: <span class="ltr">{d.playerPhase}</span></p>
        </div>
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">طرف مقابل / نقطهٔ اتصال</p>
          <p class="mt-1 truncate text-sm font-medium text-white">{d.peer ?? '—'}</p>
          <p class="ltr mt-1 truncate text-[11px] text-slate-500">{d.endpoint ?? 'بدون اتصال شبکه'}</p>
        </div>
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">مسیر شبکه (Tailscale)</p>
          <p class="mt-1 text-sm font-medium text-white">{d.route ? routeLabel(d.route) : ping?.result ? routeLabel(ping.result.route) : '—'}</p>
          {#if ping?.result}
            <p class="ltr tnum mt-1 text-[11px] text-slate-500">{ping.target} · {ping.result.rttMs != null ? `${ping.result.rttMs.toFixed(1)} ms` : '—'}{ping.result.relay ? ` · relay ${ping.result.relay}` : ''}</p>
          {:else}
            <p class="mt-1 text-[11px] text-slate-500">مسیر مستقیم یا رله با Ping مشخص می‌شود.</p>
          {/if}
        </div>
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">RTT (تخمین از نمونه‌های واقعی)</p>
          <p class="ltr tnum mt-1 text-lg font-semibold text-white">{d.rttMs != null ? `${d.rttMs.toFixed(1)} ms` : '—'}</p>
          <p class="ltr tnum mt-1 text-[11px] text-slate-500">jitter {d.jitterMs != null ? `${d.jitterMs.toFixed(1)} ms` : '—'}</p>
        </div>
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">آفست ساعت (میزبان − محلی)</p>
          <p class="ltr tnum mt-1 text-lg font-semibold text-white">{d.clockOffsetMs != null ? formatSignedMs(d.clockOffsetMs, 1) : '—'}</p>
          <p class="text-[11px] text-slate-500">{d.mode === 'host' ? 'میزبان مرجع ساعت است' : d.clockCalibrated ? 'کالیبره‌شده' : 'هنوز کالیبره نشده'}</p>
        </div>
        <div class="card p-3.5">
          <p class="text-[11px] text-slate-500">عدم قطعیت ساعت</p>
          <p class="ltr tnum mt-1 text-lg font-semibold text-white">{d.clockUncertaintyMs != null ? `±${d.clockUncertaintyMs.toFixed(1)} ms` : '—'}</p>
          <p class="ltr tnum mt-1 text-[11px] text-slate-500">{d.clockSamples} نمونه · کالیبره: {d.clockCalibrated ? 'بله' : 'خیر'}</p>
        </div>
      </section>

      <!-- Positions & drift -->
      <section class="mb-5 grid gap-3 lg:grid-cols-2">
        <div class="card p-4">
          <h2 class="section-title"><Timer size={15} class="text-rose-300" aria-hidden="true" /> موقعیت و خط زمانی</h2>
          <div class="grid grid-cols-2 gap-2 text-xs">
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">موقعیت محلی پخش‌کننده</span><span class="ltr tnum text-slate-100">{formatTime(d.localPositionMs)}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">موقعیت هدف (خط زمانی مرجع)</span><span class="ltr tnum text-slate-100">{d.targetPositionMs != null ? formatTime(d.targetPositionMs) : '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">رانش (محلی − هدف)</span><span class="ltr tnum text-slate-100">{d.driftMs != null ? formatSignedMs(d.driftMs, 1) : '— (اندازه‌گیری نشده)'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">سرعت پایه / اصلاح / مؤثر</span><span class="ltr tnum text-slate-100">{d.baseRate.toFixed(2)}× / {(d.rateCorrection * 100).toFixed(3)}٪ / {d.effectiveRate.toFixed(4)}×</span></div>
            {#if d.exactlyOnContract != null}
              <div class="col-span-2 rounded-xl p-2.5 {d.exactlyOnContract ? 'bg-emerald-500/10 text-emerald-200' : 'bg-amber-500/10 text-amber-200'}">
                <span class="flex items-center gap-1.5"><Clock size={13} aria-hidden="true" /> {d.exactlyOnContract ? 'رانش اندازه‌گیری‌شده داخل محدودهٔ مردهٔ قرارداد است.' : 'رانش اندازه‌گیری‌شده خارج از محدودهٔ مردهٔ قرارداد است؛ اصلاح در حال انجام است.'}</span>
              </div>
            {/if}
          </div>
          {#if d.partnerPositions.length > 0}
            <h3 class="mt-3 mb-1.5 text-xs font-medium text-slate-300">موقعیت تخمینی دستگاه‌های مقابل (از تله‌متری)</h3>
            <div class="space-y-1.5">
              {#each d.partnerPositions as p (p.deviceId)}
                <div class="flex flex-wrap items-center gap-2 rounded-xl bg-white/[0.03] p-2.5 text-[11px]">
                  <span class="font-medium text-slate-100">{p.name}</span>
                  <span class="chip !py-0.5 ltr tnum">{formatTime(p.positionMs)}</span>
                  <span class="chip !py-0.5 ltr tnum {Math.abs(p.driftMs) < 150 ? 'border-emerald-400/25 text-emerald-200' : Math.abs(p.driftMs) < 800 ? 'border-amber-400/25 text-amber-200' : 'border-rose-400/30 text-rose-200'}">{formatSignedMs(p.driftMs)}</span>
                  {#if p.buffering}<span class="chip !py-0.5 border-amber-400/25 text-amber-200">بافر</span>{/if}
                  {#if p.bufferedMs != null}<span class="chip !py-0.5 ltr tnum">buf {(p.bufferedMs / 1000).toFixed(1)}s</span>{/if}
                  <span class="chip !py-0.5 ltr">{p.hwdec ?? '—'}</span>
                  <span class="chip !py-0.5 ltr tnum">drop {p.droppedFrames}</span>
                </div>
              {/each}
            </div>
          {:else}
            <p class="mt-3 text-[11px] text-slate-500">دستگاه مقابل متصل یا دارای تله‌متری نیست.</p>
          {/if}
        </div>

        <div class="card p-4">
          <h2 class="section-title"><ShieldCheck size={15} class="text-rose-300" aria-hidden="true" /> وضعیت پروتکل و نشست</h2>
          <div class="grid grid-cols-2 gap-2 text-xs">
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">آخرین State Revision</span><span class="ltr tnum text-slate-100">{d.lastStateRevision ?? '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">آخرین Command Id</span><span class="ltr truncate text-slate-100">{d.lastCommandId ?? '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">عمر آخرین سیگنال/HB</span><span class="ltr tnum text-slate-100">{d.lastHeartbeatAgeMs != null ? formatAgo(d.lastHeartbeatAgeMs) : '—'}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">تلاش‌های اتصال مجدد</span><span class="ltr tnum text-slate-100">{d.reconnectAttempts}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">جبران سخت (Hard Resync)</span><span class="ltr tnum text-slate-100">{d.hardResyncs}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">اصلاح نرم (Soft)</span><span class="ltr tnum text-slate-100">{d.softAdjustments}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">بافر پخش‌کننده</span><span class="ltr tnum text-slate-100">{d.bufferedMs != null ? `${(d.bufferedMs / 1000).toFixed(1)} s` : '—'} · {d.bufferHint}</span></div>
            <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">وضعیت بافر</span><span class="text-slate-100">{d.bufferHint === 'healthy' ? 'سالم' : d.bufferHint === 'low' ? 'کم' : 'بحرانی'}</span></div>
          </div>
          {#if d.metrics.samples > 0}
            <h3 class="mt-3 mb-1.5 text-xs font-medium text-slate-300">خلاصهٔ آماری رانش (روی نمونه‌های واقعی این نشست)</h3>
            <div class="grid grid-cols-4 gap-2 text-center text-[11px]">
              <div class="rounded-xl bg-white/[0.04] p-2"><span class="block text-slate-500">P50</span><span class="ltr tnum text-slate-100">{d.metrics.driftP50Ms != null ? `${d.metrics.driftP50Ms.toFixed(1)}` : '—'}</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2"><span class="block text-slate-500">P95</span><span class="ltr tnum text-slate-100">{d.metrics.driftP95Ms != null ? `${d.metrics.driftP95Ms.toFixed(1)}` : '—'}</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2"><span class="block text-slate-500">P99</span><span class="ltr tnum text-slate-100">{d.metrics.driftP99Ms != null ? `${d.metrics.driftP99Ms.toFixed(1)}` : '—'}</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2"><span class="block text-slate-500">Max |d|</span><span class="ltr tnum text-slate-100">{d.metrics.driftMaxAbsMs != null ? `${d.metrics.driftMaxAbsMs.toFixed(1)}` : '—'}</span></div>
            </div>
            <p class="ltr tnum mt-1.5 text-[11px] text-slate-500">n={d.metrics.samples} · RTT p50 {d.metrics.rttP50Ms != null ? `${d.metrics.rttP50Ms.toFixed(1)}` : '—'} ms · RTT p95 {d.metrics.rttP95Ms != null ? `${d.metrics.rttP95Ms.toFixed(1)}` : '—'} ms · jitter {d.metrics.jitterLastMs != null ? `${d.metrics.jitterLastMs.toFixed(1)}` : '—'} ms</p>
          {/if}
        </div>
      </section>

      <!-- Charts -->
      <section class="mb-5 grid gap-3 lg:grid-cols-2">
        <Chart points={d.driftHistory} label="نمودار رانش (drift = محلی − هدف)" color="#fb7185" symmetric />
        <Chart points={d.rttHistory} label="نمودار RTT نمونه‌های همگام‌سازی ساعت" color="#38bdf8" />
      </section>

      <!-- Decoder -->
      <section class="mb-5 card p-4">
        <h2 class="section-title"><Cpu size={15} class="text-rose-300" aria-hidden="true" /> رمزگشا و پخش‌کننده</h2>
        <div class="grid grid-cols-2 gap-2 text-xs sm:grid-cols-3 lg:grid-cols-4">
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">رمزگشایی درخواستی</span><span class="ltr text-slate-100">{d.hwdecRequested ?? '—'}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">رمزگشای فعال</span><span class="ltr text-slate-100">{hwdecLabel(d.hwdecCurrent)}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">خروجی تصویر (VO)</span><span class="ltr text-slate-100">{d.decoderVo ?? '—'}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">بازگشت به نرم‌افزار</span><span class="text-slate-100">{d.hwdecFailed ? 'بله — پخش نرم‌افزاری' : 'خیر'}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">فریم‌های افتاده (خروجی)</span><span class="ltr tnum text-slate-100">{d.droppedFrames}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">فریم‌های افتاده (دیکودر)</span><span class="ltr tnum text-slate-100">{d.decoderDroppedFrames}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">حالت برنامه</span><span class="ltr text-slate-100">{d.mode}</span></div>
          <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-[11px] text-slate-500">زمان دستگاه (UTC)</span><span class="ltr tnum text-slate-100">{formatLocalClock(d.nowMs)}</span></div>
        </div>
      </section>

      <!-- Tailscale -->
      <section class="mb-5 card p-4">
        <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
          <h2 class="section-title !mb-0"><Network size={15} class="text-rose-300" aria-hidden="true" /> Tailscale و مسیر شبکه</h2>
          <div class="flex flex-wrap gap-2">
            <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.refreshNetwork()}><RefreshCw size={14} aria-hidden="true" /> تازه‌سازی وضعیت</button>
            <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.runNetcheck()}><RadioTower size={14} aria-hidden="true" /> بررسی شبکه (netcheck)</button>
            {#if pingTarget}
              <button class="btn-soft min-h-9 !px-3 text-xs" disabled={ping?.pending} onclick={() => app.runPing(pingTarget)}><Gauge size={14} aria-hidden="true" /> Ping به {pingTarget}</button>
            {/if}
          </div>
        </div>
        <div class="grid gap-3 lg:grid-cols-2">
          <div class="text-xs leading-6 text-slate-300">
            {#if ts}
              <p>وضعیت: <span class="font-medium text-slate-100">{tailscaleLabel(ts.state)}</span>{#if ts.selfIp} · IP: <span class="ltr tnum">{ts.selfIp}</span>{/if}{#if ts.selfDnsName} · MagicDNS: <span class="ltr">{ts.selfDnsName}</span>{/if}</p>
              {#if ts.magicDnsSuffix}<p class="text-slate-500">دامنهٔ tailnet: <span class="ltr">{ts.magicDnsSuffix}</span></p>{/if}
              {#if ts.error}<p class="text-amber-200/80">خطا: <span class="ltr">{ts.error}</span></p>{/if}
              {#if ts.devices.length > 0}
                <div class="mt-2 space-y-1">
                  {#each ts.devices as dev (dev.key || dev.name)}
                    <div class="flex flex-wrap items-center gap-x-2 rounded-lg bg-white/[0.03] px-2.5 py-1.5 text-[11px]">
                      <span class="h-1.5 w-1.5 rounded-full {dev.online ? 'bg-emerald-400' : 'bg-slate-600'}"></span>
                      <span class="font-medium text-slate-100">{dev.name}{#if dev.isSelf} <span class="chip !px-1.5 !py-0 text-[10px]">این دستگاه</span>{/if}</span>
                      {#if dev.os}<span class="text-slate-500">{dev.os}</span>{/if}
                      {#if dev.relay}<span class="text-slate-500">· relay {dev.relay}</span>{/if}
                    </div>
                  {/each}
                </div>
              {:else}
                <p class="text-slate-500">دستگاه دیگری در tailnet دیده نمی‌شود.</p>
              {/if}
            {:else}
              <p class="text-slate-500">اطلاعات Tailscale در دسترس نیست.</p>
            {/if}
          </div>
          <div class="space-y-2 text-[11px] leading-5">
            {#if ping}
              <div class="rounded-xl border p-2.5 {ping.pending ? 'border-white/10 bg-white/[0.03] text-slate-300' : ping.result?.reachable ? 'border-emerald-400/25 bg-emerald-950/30 text-emerald-100' : 'border-amber-400/25 bg-amber-950/30 text-amber-100'}">
                <p class="flex items-center gap-1.5 font-medium">{#if ping.pending}<LoaderCircle size={13} class="anim-spin" aria-hidden="true" />{:else if ping.result?.reachable}<CircleCheck size={13} aria-hidden="true" />{:else}<TriangleAlert size={13} aria-hidden="true" />{/if} Ping به <span class="ltr">{ping.target}</span></p>
                {#if ping.pending}
                  <p class="opacity-75">در حال اجرای <span class="ltr">tailscale ping</span>…</p>
                {:else if ping.result}
                  <p class="ltr tnum mt-0.5">route: {ping.result.route ?? 'unknown'}{ping.result.relay ? ` · relay: ${ping.result.relay}` : ''}{ping.result.rttMs != null ? ` · rtt: ${ping.result.rttMs.toFixed(1)} ms` : ''}</p>
                  {#if ping.result.summary}<p class="ltr mt-0.5 break-words opacity-70">{ping.result.summary}</p>{/if}
                {/if}
              </div>
            {/if}
            {#if app.netcheck}
              {@const nc = app.netcheck}
              <div class="rounded-xl border border-white/10 bg-white/[0.03] p-2.5 text-slate-300">
                <p class="flex items-center gap-1.5 font-medium text-slate-100"><Info size={13} aria-hidden="true" /> netcheck</p>
                <p class="ltr tnum mt-0.5">UDP: {nc.udp == null ? '—' : nc.udp ? 'yes' : 'no'} · preferred DERP: {nc.preferredDerp ?? '—'}{nc.latencyMs != null ? ` · ${nc.latencyMs.toFixed(1)} ms` : ''}</p>
                {#if nc.summary}<p class="ltr mt-0.5 break-words opacity-70">{nc.summary}</p>{/if}
              </div>
            {/if}
            <p class="text-slate-500">Tailscale فقط از طریق CLI نصب‌شده و به‌صورت فقط‌خواندنی استفاده می‌شود (status / ip / ping / netcheck). برنامه تنظیمات tailnet را تغییر نمی‌دهد، Funnel را فعال نمی‌کند و رمز یا کلید API ذخیره نمی‌کند.</p>
          </div>
        </div>
      </section>

      <!-- Notes & errors -->
      <section class="card p-4">
        <h2 class="section-title"><Info size={15} class="text-rose-300" aria-hidden="true" /> یادداشت‌ها و خطاهای اخیر</h2>
        {#if d.lastError}<p class="mb-2 rounded-xl border border-rose-400/25 bg-rose-950/30 p-2.5 text-xs text-rose-100">آخرین خطا: {d.lastError}</p>{/if}
        {#if d.notes.length === 0}
          <p class="text-xs text-slate-500">یادداشتی ثبت نشده است.</p>
        {:else}
          <ul class="space-y-1 text-xs leading-6 text-slate-300">
            {#each d.notes as n}<li class="flex items-start gap-1.5"><span class="mt-2 h-1 w-1 shrink-0 rounded-full bg-slate-500"></span><span>{n}</span></li>{/each}
          </ul>
        {/if}
        <p class="mt-3 text-[11px] leading-5 text-slate-500">خروجی‌های کپی/ذخیره‌شده پیش از خروج از برنامه پاک‌سازی می‌شوند: توکن‌ها، رمزها، پارامترهای نشانی‌ها و رشته‌های حساس حذف/ماسک می‌شوند.</p>
      </section>
    {/if}
  </div>
</div>

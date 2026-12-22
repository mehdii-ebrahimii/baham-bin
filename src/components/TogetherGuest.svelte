<script lang="ts">
  import {
    X, LogIn, LogOut, LoaderCircle, CheckCircle2, TriangleAlert, CircleCheck, Clock, Timer, FolderOpen, Link as LinkIcon,
    Hand, ShieldCheck, Users, Crown, FileVideo, Shuffle,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import {
    formatAgo, formatCountdown, formatSignedMs, formatTime, matchStatusLabel, matchWarningLabel, controlModeLabel, actionLabel, netKindLabel,
  } from '../lib/format';
  import AdvancedSection from './AdvancedSection.svelte';

  const snap = $derived(app.snapshot!);
  const s = $derived(snap.session!);
  const me = $derived(s.participants.find((p) => p.deviceId === snap.deviceId) ?? null);
  let confirmLeave = $state(false);

  function nameOf(deviceId: string): string {
    if (deviceId === snap.deviceId) return snap.deviceName;
    return s.participants.find((p) => p.deviceId === deviceId)?.name ?? 'میزبان';
  }
  async function leave() {
    if (!confirmLeave) {
      confirmLeave = true;
      setTimeout(() => (confirmLeave = false), 3500);
      return;
    }
    confirmLeave = false;
    await app.guestLeave();
  }
  const restriction = $derived.by(() => {
    if (s.controlMode === 'host_only') return 'در این نشست فقط میزبان کنترل پخش را دارد؛ شما می‌توانید تماشا کنید و واکنش بفرستید.';
    if (s.controlMode === 'guest_view_only') return 'حالت «فقط تماشا» فعال است؛ کنترل پخش در اختیار شما نیست.';
    if (s.controlMode === 'request_control' && !me?.controlGranted) return 'برای کنترل پخش باید از میزبان درخواست کنید.';
    return null;
  });
  const connectionLabel = $derived.by(() => {
    if (s.pendingApproval) return 'در انتظار تأیید میزبان';
    if (!s.connected || s.phase === 'RECONNECTING') return s.statusLine ?? 'اتصال مجدد…';
    if (!s.authAccepted) return s.statusLine ?? 'در حال اتصال…';
    if (s.degraded) return 'ارتباط ناپایدار است (DEGRADED)';
    return `متصل به میزبان «${s.partner?.name ?? '—'}»`;
  });
  const matchSimple = $derived.by(() => {
    const mr = s.matchResult;
    if (mr) {
      if (mr.timelineCompatible) return { ok: true, text: `فیلم شما با فیلم نشست هماهنگ است (${matchStatusLabel(mr.status)}).` };
      if (mr.status === 'different_cut' || mr.status === 'mismatch') return { ok: false, text: 'این نسخه با فیلم نشست سازگار نیست؛ نسخهٔ درست را باز کنید.' };
      return { ok: false, text: `${matchStatusLabel(mr.status)} — منتظر تأیید میزبان.` };
    }
    if (s.mediaRequired) return { ok: false, text: 'همان فیلم نشست را روی این دستگاه باز کنید تا تطبیق داده شود.' };
    if (s.localMediaMatched) return { ok: true, text: 'فایل محلی شما با فیلم نشست هماهنگ است.' };
    return null;
  });
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-teal-500/15 text-teal-300"><LogIn size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">نشست مهمان</p>
        <p class="ltr tnum text-[11px] text-slate-500">{s.sessionId}</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-5 p-4">
    {#if s.transfer}
      <div class="anim-fade rounded-xl border p-3 text-xs leading-6 {s.transfer.phase === 'incoming' ? 'border-rose-400/40 bg-rose-500/12 text-rose-50' : 'border-amber-400/30 bg-amber-500/10 text-amber-100'}" role="status" aria-live="assertive">
        {#if s.transfer.phase === 'incoming'}
          <p class="flex items-center gap-1.5 font-semibold text-white"><Shuffle size={15} aria-hidden="true" /> میزبانی نشست به این دستگاه منتقل شود؟</p>
          <p class="mt-1 text-rose-100/85">میزبان «{s.transfer.newHostName}» می‌خواهد نقش میزبان را به شما بدهد. با پذیرش، این دستگاه سرور خصوصی کوچکی روی نشانی مجاز راه می‌اندازد و بقیهٔ اعضا خودکار منتقل می‌شوند. فیلم‌ها هرگز جابه‌جا نمی‌شوند.</p>
          {#if s.transfer.remainingMs != null}
            <p class="mt-1 ltr tnum text-[11px] text-rose-200/80">expires in {Math.ceil(s.transfer.remainingMs / 1000)}s</p>
          {/if}
          <div class="mt-2.5 flex flex-wrap gap-2">
            <button class="btn-primary min-h-10 !px-4 text-xs" onclick={() => app.guestTransferRespond(true)}><Crown size={14} aria-hidden="true" /> می‌پذیرم و میزبان می‌شوم</button>
            <button class="btn-soft min-h-10 !px-4 text-xs" onclick={() => app.guestTransferRespond(false)}>رد کردن</button>
          </div>
        {:else if s.transfer.phase === 'preparing'}
          <p class="flex items-center gap-1.5 font-medium"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> در حال آماده‌سازی سرور میزبانی روی این دستگاه…</p>
        {:else if s.transfer.phase === 'migrating'}
          <p class="flex items-center gap-1.5 font-medium"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> انتقال میزبانی به «{s.transfer.newHostName}» — در حال اتصال به میزبان جدید…</p>
        {/if}
      </div>
    {/if}

    <!-- Connection state -->
    <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs leading-6 text-slate-300">
      {#if s.pendingApproval}
        <p class="flex items-center gap-1.5 font-medium text-slate-100"><LoaderCircle size={14} class="anim-spin text-[#fb7185]" aria-hidden="true" /> {connectionLabel}</p>
        <p class="mt-0.5 text-slate-500">هرچه زودتر میزبان درخواست را تأیید کند، اتصال ادامه پیدا می‌کند.</p>
      {:else if !s.connected || s.phase === 'RECONNECTING'}
        <p class="flex items-center gap-1.5 font-medium text-amber-200"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> {connectionLabel}</p>
        {#if s.reconnectAttempt && s.reconnectAttempt > 0}<p class="mt-0.5 ltr tnum text-slate-500">تلاش اتصال مجدد #{s.reconnectAttempt}</p>{/if}
      {:else if !s.authAccepted}
        <p class="flex items-center gap-1.5 font-medium text-slate-100"><LoaderCircle size={14} class="anim-spin text-[#fb7185]" aria-hidden="true" /> {connectionLabel}</p>
      {:else if s.degraded}
        <p class="flex items-center gap-1.5 font-medium text-amber-200"><TriangleAlert size={14} aria-hidden="true" /> {connectionLabel}</p>
      {:else}
        <p class="flex items-center gap-1.5 font-medium text-emerald-200"><CheckCircle2 size={14} aria-hidden="true" /> {connectionLabel}</p>
        <p class="mt-0.5 ltr text-slate-500">{s.net?.addresses?.[0] ?? ''}</p>
      {/if}
    </div>

    <!-- Session film + simple match -->
    {#if s.authAccepted}
      <section>
        <h3 class="section-title"><FileVideo size={15} class="text-teal-300" aria-hidden="true" /> فیلم نشست</h3>
        {#if !s.hostMedia}
          <div class="rounded-xl border border-dashed border-white/10 p-3 text-xs leading-6 text-slate-400">میزبان هنوز فیلمی انتخاب نکرده است. به‌محض انتخاب، همین‌جا نمایش داده می‌شود.</div>
        {:else}
          {@const hm = s.hostMedia}
          <div class="card p-3 text-xs text-slate-300">
            <p class="text-sm font-medium text-white">«{hm.title}»</p>
            <p class="mt-1 flex flex-wrap gap-x-2 text-[11px] text-slate-400">
              <span class="ltr tnum">{hm.durationMs ? formatTime(hm.durationMs) : '—'}</span>
              {#if hm.video[0]}<span class="ltr tnum">· {hm.video[0].width}×{hm.video[0].height}</span>{/if}
            </p>
          </div>
          {#if matchSimple}
            <div class="mt-2 rounded-xl border p-3 text-[11px] leading-5 {matchSimple.ok ? 'border-emerald-400/25 bg-emerald-950/40 text-emerald-100' : 'border-amber-400/30 bg-amber-950/40 text-amber-100'}">
              <p class="flex items-center gap-1.5"><span>{matchSimple.text}</span></p>
            </div>
          {/if}
          {#if !app.mediaLoaded}
            <div class="mt-2.5 flex flex-wrap gap-2">
              <button class="btn-primary min-h-9 !px-3 text-xs" onclick={() => app.openFiles()}><FolderOpen size={15} aria-hidden="true" /> باز کردن همین فیلم</button>
              <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.openDialog('url')}><LinkIcon size={15} aria-hidden="true" /> نشانی ویدیو</button>
            </div>
          {/if}
        {/if}
      </section>

      <!-- Control status -->
      <section>
        <h3 class="section-title"><ShieldCheck size={15} class="text-teal-300" aria-hidden="true" /> کنترل پخش</h3>
        <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs leading-6 text-slate-300">
          <p>حالت نشست: <span class="font-medium text-slate-100">{controlModeLabel(s.controlMode)}</span>{#if s.controlMode === 'request_control'} · کنترل شما: {me?.controlGranted ? 'فعال' : 'غیرفعال'}{/if}</p>
          {#if restriction}<p class="mt-1 text-slate-400">{restriction}</p>{/if}
          {#if s.controlMode === 'request_control'}
            {#if me?.controlGranted}
              <button class="btn-soft mt-2 min-h-9 !px-3 text-xs" onclick={() => app.releaseControl()}>رها کردن کنترل</button>
            {:else}
              <button class="btn-soft mt-2 min-h-9 !px-3 text-xs" onclick={() => app.requestControl()}><Hand size={14} aria-hidden="true" /> درخواست کنترل از میزبان</button>
            {/if}
          {/if}
        </div>
      </section>
    {/if}

    <!-- Leave -->
    <section class="space-y-2 border-t border-white/8 pt-4">
      <button class="btn-danger w-full text-[13px] {confirmLeave ? '!bg-rose-500/30' : ''}" onclick={leave}>
        <LogOut size={16} aria-hidden="true" /> {confirmLeave ? 'برای خروج دوباره بزنید' : 'خروج از نشست'}
      </button>
    </section>

    <AdvancedSection title="پیشرفته">
      {#if s.authAccepted}
        <div>
          <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><Timer size={13} aria-hidden="true" /> ساعت مشترک</p>
          {#if s.clockCalibrated}
            <div class="mt-1.5 grid grid-cols-2 gap-2 text-[11px]">
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">RTT</span><span class="ltr tnum text-slate-100">{s.rttMs.toFixed(1)} ms</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">Jitter</span><span class="ltr tnum text-slate-100">{s.jitterMs.toFixed(1)} ms</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">عدم قطعیت</span><span class="ltr tnum text-slate-100">±{s.uncertaintyMs.toFixed(1)} ms</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">آفست ساعت</span><span class="ltr tnum text-slate-100">{formatSignedMs(s.clockOffsetMs, 1)}</span></div>
            </div>
          {:else}
            <div class="mt-1.5 rounded-xl border border-amber-400/25 bg-amber-500/5 p-3 text-[11px] leading-5 text-amber-100">
              <p class="flex items-center gap-1.5 font-medium"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> در حال کالیبراسیون ساعت مشترک…</p>
              <p class="mt-1 opacity-75">تا پیش از کالیبراسیون، هیچ دستور زمان‌بندی‌شده‌ای اجرا نمی‌شود.</p>
              <p class="ltr tnum mt-1 opacity-60">RTT فعلی: {s.rttMs.toFixed(1)} ms</p>
            </div>
          {/if}
        </div>

        {#if s.matchResult}
          {@const mr = s.matchResult}
          <div class="rounded-xl border p-3 text-[11px] leading-5 {mr.timelineCompatible ? 'border-emerald-400/25 bg-emerald-950/40 text-emerald-100' : mr.status === 'mismatch' || mr.status === 'different_cut' ? 'border-rose-400/30 bg-rose-950/40 text-rose-100' : 'border-amber-400/30 bg-amber-950/40 text-amber-100'}">
            <p class="flex items-center gap-1.5 text-xs font-medium">
              {#if mr.timelineCompatible}<CircleCheck size={14} aria-hidden="true" />{:else}<TriangleAlert size={14} aria-hidden="true" />{/if}
              {matchStatusLabel(mr.status)} <span class="opacity-70">(امتیاز {mr.score}٪)</span>
            </p>
            {#if mr.durationDeltaMs != null}<p class="ltr tnum mt-1 opacity-80">اختلاف مدت: {mr.durationDeltaMs > 0 ? '+' : ''}{(mr.durationDeltaMs / 1000).toFixed(2)} s</p>{/if}
            {#if mr.reasons.length}<p class="mt-0.5 opacity-85">{mr.reasons.join(' · ')}</p>{/if}
            {#if mr.warnings.length}<p class="mt-0.5 opacity-70">هشدار کیفیت (فقط اطلاع‌رسانی): {mr.warnings.map(matchWarningLabel).join('، ')}</p>{/if}
            {#if mr.timelineCompatible}
              <p class="mt-1 text-[11px] opacity-75">فایل شما روی خط زمانی نشست قرار دارد{mr.suggestedOffsetMs !== 0 ? ` (با آفست ${(mr.suggestedOffsetMs / 1000).toFixed(2)} ثانیه)` : ''}.</p>
            {:else if mr.status === 'different_cut' || mr.status === 'mismatch'}
              <p class="mt-1 text-[11px] opacity-85">پخش هم‌زمان با این فایل ممکن نیست؛ نسخهٔ درست را باز کنید.</p>
            {:else}
              <p class="mt-1 text-[11px] opacity-85">میزبان باید این تطبیق را (در صورت نیاز با آفست) دستی تأیید کند.</p>
            {/if}
          </div>
        {/if}

        <div>
          <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><Users size={13} aria-hidden="true" /> اعضای نشست <span class="chip !py-0 text-[10px]">{s.participants.length}</span></p>
          <div class="mt-1.5 space-y-1.5">
            {#each s.participants as p (p.deviceId)}
              {@const self = p.deviceId === snap.deviceId}
              <div class="rounded-xl bg-white/[0.03] p-2.5 text-[11px]">
                <p class="flex flex-wrap items-center gap-1.5 text-xs text-slate-100">
                  {#if p.role === 'host'}<Crown size={14} class="text-amber-300" aria-hidden="true" />{/if}
                  <span class="truncate">{p.name}</span>
                  {#if self}<span class="chip !px-1.5 !py-0 text-[10px]">شما</span>{/if}
                  {#if p.role === 'guest'}<span class="h-2 w-2 rounded-full {p.connected ? 'bg-emerald-400' : 'bg-slate-600'}"></span>{/if}
                </p>
                <p class="mt-0.5 text-slate-500">
                  {p.role === 'host' ? 'میزبان' : p.connected ? 'مهمان — متصل' : 'مهمان — قطع'}
                  {#if p.role === 'host' && p.lastSeenMs != null} · آخرین تله‌متری {formatAgo(p.lastSeenMs)}{/if}
                </p>
                {#if p.role === 'host' && p.estimatedPositionMs != null}
                  <div class="mt-1.5 flex flex-wrap gap-1.5">
                    <span class="chip !py-0.5 ltr tnum">موقعیت میزبان {formatTime(p.estimatedPositionMs)}</span>
                    {#if p.driftMs != null}<span class="chip !py-0.5 ltr tnum">{formatSignedMs(p.driftMs)}</span>{/if}
                    {#if p.telemetryBuffering}<span class="chip !py-0.5 border-amber-400/25 text-amber-200">بافر</span>{/if}
                    {#if p.telemetryHwdec}<span class="chip !py-0.5 ltr">{p.telemetryHwdec}</span>{/if}
                  </div>
                {/if}
              </div>
            {/each}
          </div>
        </div>

        {#if s.clockCalibrated}
          <div>
            <p class="flex items-center gap-1.5 text-[11px] font-medium text-slate-300"><Timer size={13} aria-hidden="true" /> وضعیت هم‌گام‌سازی</p>
            <div class="mt-1.5 grid grid-cols-2 gap-2 text-[11px]">
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">موقعیت مرجع</span><span class="ltr tnum text-slate-100">{formatTime(s.predictedPositionMs)}</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">سرعت پایه / مؤثر</span><span class="ltr tnum text-slate-100">{s.baseRate.toFixed(2)}× / {s.effectiveRate.toFixed(3)}×</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">رانش این دستگاه</span><span class="ltr tnum text-slate-100">{s.driftMs != null ? formatSignedMs(s.driftMs, 1) : '—'}</span></div>
              <div class="rounded-xl bg-white/[0.04] p-2.5"><span class="block text-slate-500">اصلاح سرعت (Soft)</span><span class="ltr tnum text-slate-100">{(s.rateCorrection * 100).toFixed(3)}٪</span></div>
            </div>
            {#if s.barrier}
              <div class="mt-2 rounded-xl border border-teal-400/25 bg-teal-500/5 p-2.5 text-[11px] leading-5 text-teal-100">
                <p class="flex items-center gap-1.5"><LoaderCircle size={13} class="anim-spin" aria-hidden="true" /> آماده‌سازی برای «{actionLabel(s.barrier.action)}» روی موقعیت <span class="ltr tnum">{formatTime(s.barrier.targetPositionMs)}</span></p>
                <p class="mt-1 opacity-75">{s.barrier.missing.length === 0 ? 'این دستگاه آماده اعلام کرده؛ منتظر بقیه.' : 'در حال آماده‌سازی پخش‌کننده…'}</p>
              </div>
            {/if}
            {#if s.countdown}
              <div class="mt-2 rounded-xl border border-rose-400/30 bg-rose-500/10 p-2.5 text-[11px] leading-5 text-rose-100">
                <p class="flex items-center gap-1.5 font-medium"><Clock size={13} aria-hidden="true" /> {actionLabel(s.countdown.action)} در <span class="ltr tnum">{formatCountdown(s.countdown.remainingMs)}</span></p>
                {#if s.countdown.byName}<p class="text-rose-200/80">به درخواست {s.countdown.byName}</p>{/if}
              </div>
            {/if}
            {#if s.state}
              <p class="mt-2 text-[11px] text-slate-500">وضعیت مرجع: <span class="ltr">{s.state.phase}</span> · نسخهٔ <span class="ltr tnum">r{s.state.stateRevision}</span>
                {#if s.state.pauseReason} · توقف: {s.state.pauseReason.byName ? `به درخواست ${s.state.pauseReason.byName}` : s.state.pauseReason.reason}{/if}
              </p>
            {/if}
            {#if s.buffering}
              <p class="mt-1.5 text-[11px] text-amber-200">در انتظار بافر {nameOf(s.buffering.deviceId)} (سیاست سخت‌گیرانه).</p>
            {/if}
          </div>
        {/if}
      {/if}

      <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-[11px] leading-6 text-slate-400">
        <p class="flex items-center gap-1.5 text-slate-200"><ShieldCheck size={13} aria-hidden="true" /> شبکه و امنیت</p>
        <p>شبکه: {netKindLabel(s.net?.kind ?? 'lan')}{#if s.net} · <span class="ltr tnum">{s.net.bindIp}:{s.net.port}</span>{/if}</p>
        <p>این دستگاه فقط از طریق پروتکل هم‌گام‌سازی متصل است؛ هیچ فایل، مسیر یا دستوری از دستگاه شما در اختیار میزبان قرار نمی‌گیرد.</p>
      </div>
    </AdvancedSection>
  </div>
</div>

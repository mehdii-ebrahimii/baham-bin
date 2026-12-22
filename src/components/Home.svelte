<script lang="ts">
  import {
    FolderOpen, Link as LinkIcon, History as HistoryIcon, Timer, Radio, LogIn, Settings, Activity, Play, Trash2,
    ShieldCheck, TriangleAlert, Film, Users, ArrowLeft, Copy, RefreshCw, Heart, TimerReset, CircleCheck, Download,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatTime, formatAgo, formatLocalDateTime, sourceKindLabel } from '../lib/format';
  import type { HistoryEntry } from '../lib/types';

  const snap = $derived(app.snapshot!);
  const recent = $derived(app.library.history.slice(0, 8));
  const continueItem = $derived(app.library.history.find((h) => !h.finished && h.positionMs > 15000) ?? null);
  const ts = $derived(app.net?.tailscale ?? snap.tailscale);
  const tsHint = $derived(app.net?.hint ?? null);
  const tsReady = $derived(ts.state === 'running' && !!ts.selfIp);

  function openRecent(e: HistoryEntry) {
    void app.openPath(e.source);
  }
  function makeCardClick() {
    if (!app.mediaLoaded) {
      app.notify('warning', 'برای ساخت کارت سینک، ابتدا فیلم را باز کنید؛ سپس دوباره همین دکمه را بزنید.');
      void app.openFiles();
      return;
    }
    void app.manualMakeCard();
  }
  function hostClick() {
    if (app.mode === 'host') { app.openPlayer(); app.panel = 'together'; }
    else app.openDialog('host');
  }
  function joinClick() {
    if (app.mode === 'guest') { app.openPlayer(); app.panel = 'together'; }
    else app.openDialog('join');
  }
  function resumeProgress(e: HistoryEntry): number {
    if (!e.durationMs || e.durationMs <= 0) return 0;
    return Math.max(0, Math.min(100, (e.positionMs / e.durationMs) * 100));
  }
</script>

<div class="h-full overflow-y-auto">
  <div class="mx-auto max-w-6xl px-6 pb-14 pt-6 sm:px-10">
    <!-- Top bar -->
    <header class="mb-8 flex items-center justify-between gap-4">
      <div class="flex items-center gap-3">
        <div class="grid h-11 w-11 place-items-center rounded-2xl bg-gradient-to-br from-[#e11d48] to-[#9f1239] shadow-lg shadow-rose-950/40">
          <Play size={20} fill="currentColor" class="translate-x-[1px] text-white" aria-hidden="true" />
        </div>
        <div>
          <h1 class="text-xl font-bold leading-tight text-white">هم‌بین</h1>
          <p class="text-xs text-slate-400">سینمای خصوصی مشترک — بدون سرور خارجی</p>
        </div>
      </div>
      <nav class="flex items-center gap-1" aria-label="ناوبری اصلی">
        <button class="icon-btn" aria-label="کتابخانه و تاریخچه" title="کتابخانه" onclick={() => app.setView('library')}>
          <HistoryIcon size={19} aria-hidden="true" />
        </button>
        <button class="icon-btn" aria-label="تشخیص و عیب‌یابی" title="تشخیص" onclick={() => app.setView('diagnostics')}>
          <Activity size={19} aria-hidden="true" />
        </button>
        <button class="icon-btn" aria-label="تنظیمات" title="تنظیمات" onclick={() => app.setView('settings')}>
          <Settings size={19} aria-hidden="true" />
        </button>
      </nav>
    </header>

    <!-- Engine warning -->
    {#if !snap.engine.available}
      <div class="mb-6 flex items-start gap-3 rounded-2xl border border-amber-400/30 bg-amber-950/40 p-4 text-sm text-amber-100" role="alert">
        <TriangleAlert size={20} class="mt-0.5 shrink-0" aria-hidden="true" />
        <div>
          <p class="font-semibold">موتور پخش در دسترس نیست</p>
          <p class="mt-1 text-amber-100/80">{snap.engine.error ?? 'کتابخانهٔ libmpv بارگذاری نشد.'}</p>
        </div>
      </div>
    {/if}

    <!-- Hero -->
    <section class="mb-8 rounded-3xl border border-white/8 bg-[radial-gradient(120%_140%_at_85%_0%,rgba(225,29,48,0.22),rgba(12,12,13,0.9)_55%)] p-7 sm:p-9">
      <p class="mb-2 text-xs font-medium tracking-wide text-rose-300/90">تماشای هم‌زمان، دقیق و خصوصی</p>
      <h2 class="max-w-2xl text-2xl font-bold leading-snug text-white sm:text-[32px] sm:leading-[1.35]">
        فیلم را روی دستگاه خودت پخش کن؛ هم‌بین لحظه‌ها را با هم‌تماشا هم‌زمان نگه می‌دارد.
      </h2>
      <p class="mt-3 max-w-2xl text-sm leading-7 text-slate-400">
        ویدیو بین دستگاه‌ها جابه‌جا نمی‌شود. هر کس فایل خودش را دارد و فقط خط زمانی هماهنگ می‌شود — از طریق Tailscale، شبکهٔ محلی یا حتی کارت سینکِ آفلاین.
      </p>
      <div class="mt-6 flex flex-wrap gap-3">
        <button class="btn-primary text-[15px]" onclick={() => app.openFiles()}>
          <FolderOpen size={18} aria-hidden="true" /> باز کردن فایل ویدیو
        </button>
        <button class="btn-soft text-[15px]" onclick={() => app.openDialog('url')}>
          <LinkIcon size={18} aria-hidden="true" /> نشانی ویدیو (MP4 / HLS / DASH)
        </button>
        {#if continueItem}
          <button class="btn-ghost text-[15px]" onclick={() => openRecent(continueItem)}>
            <Play size={18} aria-hidden="true" /> ادامهٔ «{continueItem.title}»
          </button>
        {/if}
      </div>
      <p class="mt-4 text-xs text-slate-500">می‌توانید فایل‌ها را با کشیدن و رها کردن (Drag &amp; Drop) هم باز کنید.</p>
    </section>

    <!-- Action cards -->
    <section aria-label="حالت‌های تماشا" class="mb-9 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3">
      <!-- Open local file -->
      <button class="card card-hover group flex flex-col items-start p-5 text-start" onclick={() => app.openFiles()}>
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-rose-500/12 text-rose-300 transition-colors group-hover:bg-rose-500/20">
          <FolderOpen size={21} aria-hidden="true" />
        </span>
        <span class="text-base font-semibold text-white">باز کردن فایل محلی</span>
        <span class="mt-1.5 text-[13px] leading-6 text-slate-400">MP4، MKV، AVI، WebM، MOV، MPEG، TS و M4V — با پخش‌کنندهٔ سخت‌افزاری و بازگشت خودکار به نرم‌افزاری.</span>
      </button>

      <!-- Open URL -->
      <button class="card card-hover group flex flex-col items-start p-5 text-start" onclick={() => app.openDialog('url')}>
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-sky-500/12 text-sky-300 transition-colors group-hover:bg-sky-500/20">
          <LinkIcon size={21} aria-hidden="true" />
        </span>
        <span class="text-base font-semibold text-white">باز کردن نشانی ویدیو</span>
        <span class="mt-1.5 text-[13px] leading-6 text-slate-400">لینک مستقیم، HLS (m3u8) با انتخاب کیفیت و DASH (mpd). کاوش Range و قابلیت پیمایش پیش از پخش بررسی می‌شود.</span>
      </button>

      <!-- Continue watching -->
      <div class="card flex flex-col items-start p-5">
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-emerald-500/12 text-emerald-300">
          <HistoryIcon size={21} aria-hidden="true" />
        </span>
        {#if continueItem}
          <span class="text-base font-semibold text-white">ادامهٔ تماشا</span>
          <p class="mt-1 line-clamp-1 text-[13px] text-slate-300">{continueItem.title}</p>
          <div class="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-white/10" dir="ltr">
            <div class="h-full rounded-full bg-[#e11d48]" style={`width:${resumeProgress(continueItem)}%`}></div>
          </div>
          <p class="tnum mt-1.5 text-xs text-slate-400" dir="ltr">{formatTime(continueItem.positionMs, false)} / {formatTime(continueItem.durationMs, false)}</p>
          <button class="btn-soft mt-4 w-full" onclick={() => openRecent(continueItem)}>
            <Play size={16} aria-hidden="true" /> ادامه از {formatTime(continueItem.positionMs, false)}
          </button>
        {:else}
          <span class="text-base font-semibold text-white">ادامهٔ تماشا</span>
          <p class="mt-1.5 text-[13px] leading-6 text-slate-400">هر فیلمی که باز کنید، موقعیت پخش به‌صورت خودکار ذخیره می‌شود و از همین‌جا ادامه می‌دهید.</p>
        {/if}
      </div>

      <!-- Manual sync -->
      <div class="card flex flex-col items-start p-5">
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-violet-500/12 text-violet-300">
          <Timer size={21} aria-hidden="true" />
        </span>
        <span class="text-base font-semibold text-white">هم‌ترازی دستی (آفلاین)</span>
        <span class="mt-1.5 text-[13px] leading-6 text-slate-400">بدون هیچ اتصال شبکه‌ای: کارت سینک بسازید یا کد سینک را وارد کنید تا هر دو دستگاه سرِ زمان قرارداد، هم‌زمان شروع کنند و اختلاف به‌صورت نرم/سخت اصلاح شود.</span>
        <div class="mt-4 flex w-full flex-wrap gap-2">
          <button class="btn-soft flex-1 !px-3 text-[13px]" onclick={makeCardClick}>
            <TimerReset size={16} aria-hidden="true" /> ساخت کارت سینک
          </button>
          <button class="btn-soft flex-1 !px-3 text-[13px]" onclick={() => app.openDialog('manual')}>
            <Copy size={16} aria-hidden="true" /> اعمال کد سینک
          </button>
        </div>
      </div>

      <!-- Host -->
      <button class="card card-hover group flex flex-col items-start p-5 text-start" onclick={hostClick}>
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-[#e11d48]/12 text-[#fb7185] transition-colors group-hover:bg-[#e11d48]/20">
          <Radio size={21} aria-hidden="true" />
        </span>
        <span class="flex items-center gap-2 text-base font-semibold text-white">
          میزبانی نشست
          {#if app.mode === 'host'}<span class="chip border-rose-400/30 bg-rose-500/15 text-rose-200">فعال</span>{/if}
        </span>
        <span class="mt-1.5 text-[13px] leading-6 text-slate-400">سرور کوچک هم‌گام‌سازی داخل همین برنامه روی نشانی Tailscale یا شبکهٔ محلی اجرا می‌شود؛ مهمان‌ها فقط با تأیید شما وارد می‌شوند.</span>
      </button>

      <!-- Join -->
      <button class="card card-hover group flex flex-col items-start p-5 text-start" onclick={joinClick}>
        <span class="mb-4 grid h-11 w-11 place-items-center rounded-xl bg-teal-500/12 text-teal-300 transition-colors group-hover:bg-teal-500/20">
          <LogIn size={21} aria-hidden="true" />
        </span>
        <span class="flex items-center gap-2 text-base font-semibold text-white">
          ورود به نشست
          {#if app.mode === 'guest'}<span class="chip border-teal-400/30 bg-teal-500/15 text-teal-200">متصل/در حال اتصال</span>{/if}
        </span>
        <span class="mt-1.5 text-[13px] leading-6 text-slate-400">کد یا متن دعوت را جای‌گذاری کنید، یا نشانی Tailscale / MagicDNS / شبکهٔ محلی میزبان را دستی وارد کنید.</span>
      </button>
    </section>

    <!-- Network strip -->
    <section class="mb-9 flex flex-col gap-3 rounded-2xl border border-white/8 bg-[#0c0c0d] p-5 sm:flex-row sm:items-center sm:justify-between">
      <div class="flex items-start gap-3">
        <span class="mt-0.5 grid h-9 w-9 shrink-0 place-items-center rounded-xl {tsReady ? 'bg-emerald-500/12 text-emerald-300' : 'bg-white/5 text-slate-400'}">
          {#if tsReady}<ShieldCheck size={18} aria-hidden="true" />{:else}<Users size={18} aria-hidden="true" />{/if}
        </span>
        <div>
          <p class="text-sm font-semibold text-white">
            {#if tsReady}
              Tailscale متصل است <span class="ltr tnum ms-2 text-xs font-normal text-slate-400">{ts.selfIp}</span>
            {:else if ts.state === 'not_installed'}
              Tailscale نصب نیست
            {:else if ts.state === 'not_running'}
              سرویس Tailscale در حال اجرا نیست
            {:else if ts.state === 'needs_login'}
              Tailscale وارد حساب نشده است
            {:else}
              وضعیت Tailscale نامشخص است
            {/if}
          </p>
          <p class="mt-0.5 text-xs leading-5 text-slate-400">
            {tsHint ?? ts.hint ?? 'بدون Tailscale هم می‌توانید از شبکهٔ محلی خصوصی یا هم‌ترازی دستی آفلاین استفاده کنید.'}
            {#if ts.selfDnsName && tsReady} <span class="ltr tnum text-slate-500">· {ts.selfDnsName}</span>{/if}
          </p>
        </div>
      </div>
      <div class="flex shrink-0 flex-wrap items-center gap-2">
        {#if ts.state === 'not_installed'}
          <button class="btn-primary text-[13px]" onclick={() => app.openTsInstall()}>
            <Download size={15} aria-hidden="true" /> نصب Tailscale از برنامه
          </button>
        {:else if ts.state === 'needs_login'}
          <button class="btn-primary text-[13px]" onclick={() => app.startTsLogin()}>
            <LogIn size={15} aria-hidden="true" /> ورود به Tailscale
          </button>
        {/if}
        <button class="btn-soft text-[13px]" onclick={() => app.refreshNetwork()}>
          <RefreshCw size={15} aria-hidden="true" /> بررسی شبکه
        </button>
      </div>
    </section>

    <!-- Recent media -->
    <section aria-label="رسانه‌های اخیر">
      <div class="mb-3 flex items-center justify-between">
        <h3 class="flex items-center gap-2 text-base font-semibold text-white"><Film size={18} class="text-rose-300" aria-hidden="true" /> رسانه‌های اخیر</h3>
        {#if app.library.history.length > 0}
          <button class="btn-ghost !min-h-9 !px-3 text-[13px]" onclick={() => app.setView('library')}>
            همهٔ کتابخانه <ArrowLeft size={15} aria-hidden="true" />
          </button>
        {/if}
      </div>
      {#if recent.length === 0}
        <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm text-slate-500">
          هنوز فیلمی باز نکرده‌اید. اولین فایل را باز کنید تا اینجا و در «ادامهٔ تماشا» ظاهر شود.
        </div>
      {:else}
        <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
          {#each recent as e (e.source)}
            <div class="card card-hover flex items-center gap-3 p-3.5">
              <button class="group flex min-w-0 flex-1 items-center gap-3.5 text-start" onclick={() => openRecent(e)} aria-label={`پخش ${e.title}`}>
                <span class="grid h-12 w-12 shrink-0 place-items-center rounded-xl bg-white/5 text-slate-300 transition-colors group-hover:bg-[#e11d48]/20 group-hover:text-rose-200">
                  <Play size={18} aria-hidden="true" />
                </span>
                <span class="min-w-0 flex-1">
                  <span class="line-clamp-1 text-sm font-medium text-slate-100">{e.title}</span>
                  <span class="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-slate-400">
                    <span>{sourceKindLabel(e.sourceKind)}</span>
                    {#if e.resolution}<span class="ltr tnum">{e.resolution}</span>{/if}
                    {#if e.durationMs}<span class="ltr tnum">{formatTime(e.positionMs, false)} / {formatTime(e.durationMs, false)}</span>{/if}
                    <span>{formatAgo(Date.now() - e.updatedAtMs)}</span>
                  </span>
                  {#if e.durationMs && e.durationMs > 0}
                    <span class="mt-1.5 block h-1 w-full overflow-hidden rounded-full bg-white/8" dir="ltr">
                      <span class="block h-full rounded-full bg-[#e11d48]/80" style={`width:${resumeProgress(e)}%`}></span>
                    </span>
                  {/if}
                </span>
              </button>
              {#if app.library.favorites.includes(e.source)}
                <Heart size={15} class="shrink-0 text-rose-400" fill="currentColor" aria-label="علاقه‌مندی" />
              {/if}
              <button class="icon-btn !h-9 !w-9" aria-label={`حذف ${e.title} از تاریخچه`} title="حذف از تاریخچه" onclick={() => app.historyRemove(e.source)}>
                <Trash2 size={16} aria-hidden="true" />
              </button>
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <footer class="mt-12 flex flex-wrap items-center justify-between gap-2 text-xs text-slate-600">
      <span class="flex items-center gap-1.5"><CircleCheck size={13} aria-hidden="true" /> بدون تحلیل‌گر بیرونی • بدون سرور ابری • داده‌ها فقط روی همین دستگاه</span>
      <span class="ltr tnum">Baham Bin v{snap.appVersion}</span>
    </footer>
  </div>
</div>

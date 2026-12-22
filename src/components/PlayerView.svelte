<script lang="ts">
  import { FolderOpen, Link as LinkIcon, LoaderCircle, TriangleAlert, Radio, LogIn, Copy, Timer, Film, CheckCircle2, UserCheck, Clock } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatBytes, formatTime, formatLocalClock, matchStatusLabel, shortHash } from '../lib/format';
  import VideoSlot from './VideoSlot.svelte';
  import ControlDeck from './ControlDeck.svelte';
  import SettingsMenu from './SettingsMenu.svelte';
  import TogetherPanel from './TogetherPanel.svelte';
  import ManualPanel from './ManualPanel.svelte';
  import PlaylistPanel from './PlaylistPanel.svelte';
  import HostSetupPanel from './HostSetupPanel.svelte';
  import JoinSetupPanel from './JoinSetupPanel.svelte';
  import ChatPanel from './ChatPanel.svelte';
  import Toasts from './Toasts.svelte';

  const snap = $derived(app.snapshot!);
  const session = $derived(app.session);
  const manual = $derived(app.manual);
  const showDeck = $derived(app.controlsVisible || !app.fullscreen);
  const asideOpen = $derived(app.panel !== 'none');
  const ambient = $derived.by(() => {
    const rgb = app.player?.ambientRgb;
    if (!snap.prefs.ambientMode || !rgb || !app.mediaLoaded) return '';
    const [r, g, b] = rgb;
    return `background: radial-gradient(70% 50% at 50% 0%, rgba(${r},${g},${b},0.30), transparent 70%), radial-gradient(55% 45% at 0% 100%, rgba(${r},${g},${b},0.16), transparent 70%), #000;`;
  });

  async function copyInvite() {
    const inv = session?.invite;
    if (inv) await app.copy(inv.text, 'متن دعوت‌نامه کپی شد.');
  }
</script>

<div class="relative flex h-full w-full flex-col overflow-hidden bg-black" style={ambient}
  onpointermove={() => app.showControls()} onpointerdown={() => app.showControls()} role="application" aria-label="پخش‌کنندهٔ هم‌بین">

  <div class="relative flex min-h-0 flex-1">
    <!-- Chat sidebar — physically on the right: in RTL the first flex child sits at the right edge -->
    {#if app.chatOpen}
      <aside class="anim-fade flex w-[min(340px,40vw)] min-w-[280px] max-w-[380px] shrink-0 flex-col overflow-hidden border-e border-white/10 bg-[#08080a]" aria-label="چت نشست">
        <ChatPanel />
      </aside>
    {/if}

    <!-- Video stage: the native surface is moved to exactly this rectangle -->
    <div class="relative min-w-0 flex-1 overflow-hidden bg-black">
      <VideoSlot visible={app.surfaceVisible} />

      {#if !app.mediaLoaded || !app.engineOk}
        <div class="absolute inset-0 overflow-y-auto bg-[#050506]">
          <div class="flex min-h-full items-center justify-center p-5 sm:p-8">
            <div class="w-full max-w-2xl">
              {#if !app.engineOk}
                <div class="card border-amber-400/25 p-6" role="alert">
                  <div class="mb-2 flex items-center gap-2 text-amber-200"><TriangleAlert size={20} aria-hidden="true" /><h2 class="text-base font-semibold">موتور پخش در دسترس نیست</h2></div>
                  <p class="text-sm leading-7 text-slate-300">{snap.engine.error ?? 'کتابخانهٔ libmpv بارگذاری نشد.'}</p>
                  <p class="mt-2 text-xs leading-6 text-slate-500">رابط کاربری، نشست و هم‌ترازی کار می‌کنند اما برای نمایش ویدیو باید libmpv نصب یا مسیر آن با متغیر محیطی <span class="ltr">CINEMA_LIBMPV_PATH</span> مشخص شود.</p>
                </div>
              {:else if app.media && !app.media.loaded}
                <div class="card flex flex-col items-center gap-3 p-8 text-center">
                  <LoaderCircle size={30} class="anim-spin text-[#fb7185]" aria-hidden="true" />
                  <h2 class="text-lg font-semibold text-white">در حال آماده‌سازی «{app.media.title}»</h2>
                  <p class="max-w-md text-sm leading-6 text-slate-400">استریم‌ها و کدک‌ها شناسایی می‌شوند؛ لحظه‌ای صبر کنید.</p>
                  <p class="ltr max-w-full truncate text-xs text-slate-500" title={app.media.displaySource}>{app.media.displaySource}</p>
                </div>
              {:else if app.mode === 'host' && session}
                <div class="card p-6">
                  <div class="mb-4 flex items-center gap-2 text-rose-200"><Radio size={20} aria-hidden="true" /><h2 class="text-base font-semibold text-white">نشست میزبانی فعال است</h2></div>
                  <p class="text-sm leading-7 text-slate-300">برای شروع تماشای هم‌زمان، فیلم را باز کنید. تا آن موقع مهمان‌ها می‌توانند با دعوت‌نامه وارد شوند و در انتظار بمانند.</p>
                  {#if session.invite}
                    <div class="mt-4 rounded-xl border border-white/10 bg-black/40 p-3.5">
                      <p class="label">کد دعوت (برای دوستتان بفرستید)</p>
                      <p class="ltr max-h-24 overflow-y-auto break-all rounded-lg bg-black/50 p-2.5 font-mono text-[11px] leading-5 text-slate-300" dir="ltr">{session.invite.code}</p>
                      <div class="mt-2 flex flex-wrap gap-2">
                        <button class="btn-soft min-h-9 !px-3 text-xs" onclick={copyInvite}><Copy size={14} aria-hidden="true" /> کپی دعوت‌نامه</button>
                        <span class="chip ltr tnum">{session.invite.host}:{session.invite.port}</span>
                      </div>
                    </div>
                  {/if}
                  <div class="mt-5 flex flex-wrap gap-2">
                    <button class="btn-primary text-sm" onclick={() => app.openFiles()}><FolderOpen size={17} aria-hidden="true" /> باز کردن فایل فیلم</button>
                    <button class="btn-soft text-sm" onclick={() => app.openDialog('url')}><LinkIcon size={17} aria-hidden="true" /> نشانی ویدیو</button>
                  </div>
                </div>
              {:else if app.mode === 'guest' && session}
                <div class="card p-6">
                  {#if session.pendingApproval}
                    <div class="flex flex-col items-center gap-3 py-4 text-center">
                      <LoaderCircle size={28} class="anim-spin text-[#fb7185]" aria-hidden="true" />
                      <h2 class="text-lg font-semibold text-white">درخواست ورود ارسال شد</h2>
                      <p class="text-sm text-slate-400">در انتظار تأیید میزبان بمانید… به‌محض تأیید، اتصال ادامه پیدا می‌کند.</p>
                      <button class="btn-ghost mt-2 text-sm" onclick={() => app.guestLeave()}>انصراف</button>
                    </div>
                  {:else if !session.authAccepted}
                    <div class="flex flex-col items-center gap-3 py-4 text-center">
                      <LoaderCircle size={28} class="anim-spin text-[#fb7185]" aria-hidden="true" />
                      <h2 class="text-base font-semibold text-white">{session.statusLine ?? 'در حال اتصال…'}</h2>
                      <p class="ltr text-xs text-slate-500">{session.net?.addresses?.[0] ?? ''}</p>
                      {#if session.reconnectAttempt && session.reconnectAttempt > 0}
                        <p class="text-xs text-amber-200">تلاش اتصال مجدد شمارهٔ <span class="ltr tnum">{session.reconnectAttempt}</span></p>
                      {/if}
                      <button class="btn-ghost mt-2 text-sm" onclick={() => app.guestLeave()}>قطع اتصال</button>
                    </div>
                  {:else if !session.hostMedia}
                    <div class="flex flex-col items-center gap-3 py-4 text-center">
                      <CheckCircle2 size={28} class="text-emerald-400" aria-hidden="true" />
                      <h2 class="text-lg font-semibold text-white">به نشست متصل شدید</h2>
                      <p class="text-sm text-slate-400">میزبان هنوز فیلمی برای نشست انتخاب نکرده است. به‌محض انتخاب فیلم، همین‌جا نمایش داده می‌شود تا همان را باز کنید.</p>
                    </div>
                  {:else}
                    {@const hm = session.hostMedia}
                    <div class="flex items-center gap-2 text-teal-200"><Film size={20} aria-hidden="true" /><h2 class="text-base font-semibold text-white">فیلم نشست: «{hm.title}»</h2></div>
                    <div class="mt-3 grid grid-cols-2 gap-2 text-xs text-slate-300 sm:grid-cols-3">
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">مدت</span><span class="ltr tnum">{hm.durationMs ? formatTime(hm.durationMs) : '—'}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">رزولوشن</span><span class="ltr tnum">{hm.video[0] ? `${hm.video[0].width}×${hm.video[0].height}` : '—'}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">کدک</span><span class="ltr">{hm.video[0]?.codec ?? '—'}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">حجم فایل مرجع</span><span class="ltr tnum">{formatBytes(hm.sizeBytes)}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">اثر انگشت نمونه</span><span class="ltr tnum">{shortHash(hm.fingerprint)}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">هش کامل</span><span class="ltr tnum">{shortHash(hm.contentHash)}</span></div>
                    </div>
                    {#if session.matchResult}
                      {@const mr = session.matchResult}
                      <div class="mt-4 rounded-xl border p-3 text-sm {mr.timelineCompatible ? 'border-emerald-400/25 bg-emerald-950/40 text-emerald-100' : mr.status === 'mismatch' || mr.status === 'different_cut' ? 'border-rose-400/30 bg-rose-950/40 text-rose-100' : 'border-amber-400/30 bg-amber-950/40 text-amber-100'}">
                        <p class="font-medium">وضعیت تطبیق: {matchStatusLabel(mr.status)}</p>
                        {#if mr.durationDeltaMs != null}<p class="mt-1 text-xs opacity-80 tnum ltr">اختلاف مدت: {mr.durationDeltaMs > 0 ? '+' : ''}{(mr.durationDeltaMs / 1000).toFixed(1)} s</p>{/if}
                        {#if mr.reasons.length}<p class="mt-1 text-xs leading-6 opacity-80">{mr.reasons.join(' · ')}</p>{/if}
                        {#if mr.warnings.length}<p class="mt-1 text-xs leading-6 opacity-80">هشدارهای کیفیت (مهم نیستند): {mr.warnings.join(' · ')}</p>{/if}
                      </div>
                    {:else if session.mediaRequired}
                      <p class="mt-4 text-sm leading-7 text-slate-300">همین فیلم را روی دستگاه خودتان باز کنید (فایل محلی یا نشانی). فقط خط زمانی هماهنگ می‌شود و ویدیو منتقل نمی‌شود. پس از باز شدن، فایل شما با فیلم میزبان تطبیق داده می‌شود.</p>
                    {/if}
                    <div class="mt-5 flex flex-wrap gap-2">
                      <button class="btn-primary text-sm" onclick={() => app.openFiles()}><FolderOpen size={17} aria-hidden="true" /> باز کردن همین فیلم</button>
                      <button class="btn-soft text-sm" onclick={() => app.openDialog('url')}><LinkIcon size={17} aria-hidden="true" /> نشانی ویدیو</button>
                    </div>
                  {/if}
                </div>
              {:else if app.mode === 'manual_sync' && manual}
                <div class="card p-6">
                  <div class="mb-3 flex items-center gap-2 text-violet-200"><Timer size={20} aria-hidden="true" /><h2 class="text-base font-semibold text-white">هم‌ترازی دستی (آفلاین)</h2></div>
                  {#if manual.contract}
                    <div class="grid grid-cols-2 gap-2 text-xs text-slate-300 sm:grid-cols-3">
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">فیلم قرارداد</span>{manual.contract.title || '—'}</div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">شروع (به وقت محلی)</span><span class="ltr tnum">{formatLocalClock(manual.startAtUtcMs ?? 0)}</span></div>
                      <div class="rounded-xl bg-white/5 p-2.5"><span class="block text-slate-500">موقعیت شروع</span><span class="ltr tnum">{formatTime(manual.positionMs ?? 0)}</span></div>
                    </div>
                    <p class="mt-4 text-sm leading-7 text-slate-300">برای شروع، همان فیلم کارت سینک را روی این دستگاه باز کنید. در پنل «هم‌ترازی دستی» وضعیت آماده‌سازی و شمارش معکوس را می‌بینید.</p>
                    <div class="mt-4 flex flex-wrap gap-2">
                      <button class="btn-primary text-sm" onclick={() => app.openFiles()}><FolderOpen size={17} aria-hidden="true" /> باز کردن فیلم قرارداد</button>
                      <button class="btn-ghost text-sm" onclick={() => app.manualCancel()}>لغو هم‌ترازی</button>
                    </div>
                  {:else}
                    <p class="text-sm text-slate-300">برای هم‌ترازی دستی، ابتدا فیلم را باز کنید و از پنل کنار، کارت سینک بسازید یا کد سینک را اعمال کنید.</p>
                    <div class="mt-4 flex flex-wrap gap-2">
                      <button class="btn-primary text-sm" onclick={() => app.openFiles()}><FolderOpen size={17} aria-hidden="true" /> باز کردن فیلم</button>
                    </div>
                  {/if}
                </div>
              {:else}
                <div class="card flex flex-col items-center gap-4 p-8 text-center sm:p-10">
                  <div class="grid h-16 w-16 place-items-center rounded-2xl bg-gradient-to-br from-[#e11d48] to-[#9f1239] shadow-xl shadow-rose-950/40">
                    <Film size={28} class="text-white" aria-hidden="true" />
                  </div>
                  <h2 class="text-xl font-bold text-white">آمادهٔ تماشا هستید؟</h2>
                  <p class="max-w-md text-sm leading-7 text-slate-400">یک فیلم محلی باز کنید یا نشانی ویدیو (MP4، HLS یا DASH) را وارد کنید. می‌توانید فایل را با Drag &amp; Drop هم رها کنید.</p>
                  <div class="flex flex-wrap justify-center gap-2">
                    <button class="btn-primary text-sm" onclick={() => app.openFiles()}><FolderOpen size={17} aria-hidden="true" /> باز کردن فایل</button>
                    <button class="btn-soft text-sm" onclick={() => app.openDialog('url')}><LinkIcon size={17} aria-hidden="true" /> نشانی ویدیو</button>
                    <button class="btn-ghost text-sm" onclick={() => app.setView('home')}>بازگشت به خانه</button>
                  </div>
                </div>
              {/if}
            </div>
          </div>
        </div>
      {/if}
    </div>

    <!-- Left sidebar (session / manual sync / playlist / full setup forms) -->
    {#if asideOpen}
      <aside class="anim-fade flex w-[min(390px,46vw)] min-w-[300px] max-w-[420px] shrink-0 flex-col overflow-y-auto border-s border-white/10 bg-[#08080a]" aria-label="پنل کناری">
        {#if app.panel === 'together'}
          <TogetherPanel />
        {:else if app.panel === 'manual'}
          <ManualPanel />
        {:else if app.panel === 'playlist'}
          <PlaylistPanel />
        {:else if app.panel === 'host_setup'}
          <HostSetupPanel />
        {:else if app.panel === 'join_setup'}
          <JoinSetupPanel />
        {/if}
      </aside>
    {/if}
  </div>

  <!-- Control deck (webview area below the video; the native surface never overlaps it) -->
  {#if showDeck}
    <div class="relative z-20 shrink-0 border-t border-white/8 bg-[#070708]">
      <Toasts inline />
      {#if app.sheet === 'settings' && app.controlsVisible}
        <SettingsMenu />
      {/if}
      <ControlDeck />
    </div>
  {/if}
</div>

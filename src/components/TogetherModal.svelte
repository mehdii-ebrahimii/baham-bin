<script lang="ts">
  import { X, Radio, LogIn, Timer, Copy, LoaderCircle, FolderOpen, ArrowRight } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';

  const snap = $derived(app.snapshot!);
  let busy = $state<string | null>(null);
  let inviteInput = $state('');
  let manualInput = $state('');

  const open = $derived(app.dialog === 'together' || app.dialog === 'host' || app.dialog === 'join' || app.dialog === 'manual');
  const inviteCode = $derived(app.session?.invite?.code ?? null);

  const header = $derived.by(() => {
    switch (app.dialog) {
      case 'together': return { title: 'هم‌تماشا', sub: 'تماشای هم‌زمان با دوستتان' };
      case 'host': return app.hostStarted
        ? { title: 'نشست آماده است', sub: 'کد دعوت را برای دوستتان بفرستید' }
        : { title: 'میزبانی نشست', sub: 'با تنظیمات پیش‌فرض شروع کن' };
      case 'join': return app.joinSubmitted
        ? { title: 'ورود به نشست', sub: '' }
        : { title: 'ورود به نشست', sub: 'کد دعوت را جای‌گذاری کنید' };
      case 'manual': return app.manualCode != null
        ? { title: 'سینک دستی (آفلاین)', sub: 'کد سینک را برای دوستتان بفرستید' }
        : { title: 'سینک دستی (آفلاین)', sub: 'بدون اتصال شبکه' };
      default: return { title: '', sub: '' };
    }
  });

  const joinStatus = $derived.by(() => {
    const s = app.session;
    if (!s) return 'در حال اتصال…';
    if (s.authAccepted) return `به نشست «${s.partner?.name ?? 'میزبان'}» متصل شدید.`;
    if (s.pendingApproval) return 'درخواست ورود ارسال شد؛ منتظر تأیید میزبان باشید.';
    return s.statusLine ?? 'در حال اتصال…';
  });

  async function startHostDefault() {
    busy = 'host';
    await app.hostStart({
      bindIp: 'auto',
      port: snap.prefs.port,
      controlMode: snap.prefs.controlMode,
      bufferingPolicy: snap.prefs.bufferingPolicy,
      autoApprove: snap.prefs.autoApproveGuests,
    });
    busy = null;
  }
  async function submitJoin() {
    const code = inviteInput.trim();
    if (!code) {
      app.notify('warning', 'کد یا متن دعوت‌نامه را جای‌گذاری کنید.');
      return;
    }
    busy = 'join';
    await app.guestJoin({ invite: code });
    busy = null;
  }
  async function createManualCard() {
    busy = 'manual';
    await app.manualMakeCard(null, snap.prefs.manualLeadMs, app.media?.title ?? null);
    busy = null;
  }
  async function applyManual() {
    const code = manualInput.trim();
    if (!code) {
      app.notify('warning', 'کد یا متن کارت سینک را جای‌گذاری کنید.');
      return;
    }
    busy = 'manual';
    await app.manualApplyCard(code);
    busy = null;
  }
  function close() {
    app.closeDialog();
  }
</script>

{#if open}
  <div class="anim-fade fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4 backdrop-blur-sm" role="presentation"
    onclick={(e) => { if (e.target === e.currentTarget) close(); }}>
    <div class="anim-pop flex max-h-[90vh] w-full max-w-md flex-col overflow-hidden rounded-3xl border border-white/10 bg-[#0e0e11] shadow-2xl shadow-black/70" role="dialog" aria-modal="true" aria-label={header.title} tabindex="-1">
      <div class="flex items-start justify-between gap-3 border-b border-white/8 px-5 py-4">
        <div>
          <h2 class="text-base font-semibold text-white">{header.title}</h2>
          {#if header.sub}<p class="mt-0.5 text-xs leading-5 text-slate-400">{header.sub}</p>{/if}
        </div>
        <button class="icon-btn !h-9 !w-9" aria-label="بستن پنجره" onclick={close}><X size={17} aria-hidden="true" /></button>
      </div>

      <div class="overflow-y-auto p-5">
        {#if app.dialog === 'together'}
          <div class="space-y-2.5">
            <button class="card card-hover flex w-full items-center gap-3.5 p-3.5 text-start" onclick={() => app.openDialog('host')}>
              <span class="grid h-11 w-11 shrink-0 place-items-center rounded-2xl bg-[#e11d48]/15 text-[#fb7185]"><Radio size={20} aria-hidden="true" /></span>
              <span class="flex-1"><span class="block text-sm font-semibold text-white">میزبانی نشست</span><span class="mt-0.5 block text-[11px] leading-5 text-slate-400">فیلم را روی این دستگاه پخش می‌کنم و بقیه هم‌زمان تماشا می‌کنند.</span></span>
              <ArrowRight size={16} class="rotate-180 text-slate-500" aria-hidden="true" />
            </button>
            <button class="card card-hover flex w-full items-center gap-3.5 p-3.5 text-start" onclick={() => app.openDialog('join')}>
              <span class="grid h-11 w-11 shrink-0 place-items-center rounded-2xl bg-teal-500/15 text-teal-300"><LogIn size={20} aria-hidden="true" /></span>
              <span class="flex-1"><span class="block text-sm font-semibold text-white">ورود به نشست</span><span class="mt-0.5 block text-[11px] leading-5 text-slate-400">با کد دعوت دوستم وارد می‌شوم و همان فیلم را باز می‌کنم.</span></span>
              <ArrowRight size={16} class="rotate-180 text-slate-500" aria-hidden="true" />
            </button>
            <button class="card card-hover flex w-full items-center gap-3.5 p-3.5 text-start" onclick={() => app.openDialog('manual')}>
              <span class="grid h-11 w-11 shrink-0 place-items-center rounded-2xl bg-violet-500/15 text-violet-300"><Timer size={20} aria-hidden="true" /></span>
              <span class="flex-1"><span class="block text-sm font-semibold text-white">سینک دستی (آفلاین)</span><span class="mt-0.5 block text-[11px] leading-5 text-slate-400">بدون شبکه؛ با یک کد سینک هر دو دستگاه سرِ یک زمان شروع می‌کنند.</span></span>
              <ArrowRight size={16} class="rotate-180 text-slate-500" aria-hidden="true" />
            </button>
          </div>

        {:else if app.dialog === 'host'}
          {#if !app.hostStarted}
            <div class="space-y-3">
              <p class="text-xs leading-6 text-slate-400">با تنظیمات پیش‌فرض (نشانی خودکار، پورت {snap.prefs.port}، کنترل مشترک) شروع کن. بعد از شروع، کد دعوت را می‌بینی.</p>
              <button class="btn-primary w-full text-sm" disabled={busy !== null} onclick={startHostDefault}>
                <Radio size={16} aria-hidden="true" /> {busy === 'host' ? 'در حال راه‌اندازی…' : 'شروع میزبانی'}
              </button>
              <button class="btn-ghost w-full text-xs" onclick={() => app.openHostAdvanced()}>تنظیمات پیشرفته…</button>
            </div>
          {:else if inviteCode}
            <div class="space-y-3">
              <div class="flex items-stretch gap-2">
                <p class="ltr max-h-28 min-w-0 flex-1 select-text overflow-y-auto break-all rounded-xl border border-white/8 bg-black/50 p-3 font-mono text-[11px] leading-5 text-slate-200" dir="ltr">{inviteCode}</p>
                <button class="btn-soft shrink-0 !px-3" aria-label="کپی کد دعوت" title="کپی کد دعوت" onclick={() => app.copy(inviteCode, 'کد دعوت کپی شد.')}>
                  <Copy size={15} aria-hidden="true" /><span class="text-xs">کپی</span>
                </button>
              </div>
              <button class="btn-primary w-full text-sm" onclick={close}>تأیید</button>
            </div>
          {:else}
            <div class="flex items-center justify-center gap-2 py-4 text-xs text-slate-400"><LoaderCircle size={16} class="anim-spin" aria-hidden="true" /> در حال ساخت دعوت‌نامه…</div>
          {/if}

        {:else if app.dialog === 'join'}
          {#if !app.joinSubmitted}
            <div class="space-y-3">
              <textarea class="input ltr min-h-24 resize-y py-2 font-mono text-[11px] leading-5" dir="ltr" autofocus spellcheck="false"
                aria-label="کد یا متن دعوت‌نامه" placeholder="کد دعوت را اینجا جای‌گذاری کنید…" bind:value={inviteInput}></textarea>
              <button class="btn-primary w-full text-sm" disabled={busy !== null} onclick={submitJoin}>
                <LogIn size={16} aria-hidden="true" /> {busy === 'join' ? 'در حال اتصال…' : 'ورود به نشست'}
              </button>
              <button class="btn-ghost w-full text-xs" onclick={() => app.openJoinAdvanced()}>تنظیمات پیشرفته…</button>
            </div>
          {:else}
            <div class="space-y-3">
              <p class="flex items-start gap-2 rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs leading-6 text-slate-200">
                {#if app.session?.authAccepted}
                  <span class="mt-1.5 h-2 w-2 shrink-0 rounded-full bg-emerald-400"></span>
                {:else}
                  <LoaderCircle size={15} class="mt-1 shrink-0 anim-spin text-[#fb7185]" aria-hidden="true" />
                {/if}
                <span>{joinStatus}</span>
              </p>
              <button class="btn-primary w-full text-sm" onclick={close}>تأیید</button>
            </div>
          {/if}

        {:else if app.dialog === 'manual'}
          {#if app.manualCode == null}
            <div class="space-y-3">
              {#if app.mediaLoaded}
                <p class="text-xs leading-6 text-slate-400">فیلم فعلی: «{app.media?.title}»</p>
                <button class="btn-primary w-full text-sm" disabled={busy !== null} onclick={createManualCard}>
                  <Timer size={16} aria-hidden="true" /> {busy === 'manual' ? 'در حال ساخت…' : 'ساخت کد سینک'}
                </button>
              {:else}
                <div class="rounded-xl border border-dashed border-white/10 p-3 text-xs leading-6 text-slate-400">
                  برای ساخت کد سینک، ابتدا فیلم را باز کنید.
                  <button class="btn-soft mt-2 min-h-9 w-full !px-3 text-xs" onclick={() => app.openFiles()}><FolderOpen size={15} aria-hidden="true" /> باز کردن فیلم</button>
                </div>
              {/if}
              <div class="flex items-center gap-2 text-[10px] text-slate-600"><span class="h-px flex-1 bg-white/8"></span>یا کد آماده را اعمال کنید<span class="h-px flex-1 bg-white/8"></span></div>
              <textarea class="input ltr min-h-20 resize-y py-2 font-mono text-[11px] leading-5" dir="ltr" spellcheck="false"
                aria-label="کد سینک" placeholder="کد سینک (BBMS1.…)" bind:value={manualInput}></textarea>
              <button class="btn-soft w-full text-xs" disabled={busy !== null} onclick={applyManual}>اعمال کد سینک</button>
              <button class="btn-ghost w-full text-xs" onclick={() => app.openManualAdvanced()}>تنظیمات پیشرفته…</button>
            </div>
          {:else}
            <div class="space-y-3">
              {#if app.manualCode.length > 0}
                <div class="flex items-stretch gap-2">
                  <p class="ltr max-h-28 min-w-0 flex-1 select-text overflow-y-auto break-all rounded-xl border border-white/8 bg-black/50 p-3 font-mono text-[11px] leading-5 text-slate-200" dir="ltr">{app.manualCode}</p>
                  <button class="btn-soft shrink-0 !px-3" aria-label="کپی کد سینک" title="کپی کد سینک" onclick={() => app.copy(app.manualCode ?? '', 'کد سینک کپی شد.')}>
                    <Copy size={15} aria-hidden="true" /><span class="text-xs">کپی</span>
                  </button>
                </div>
              {:else}
                <p class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-xs text-slate-200">قرارداد فعال شد؛ آمادهٔ هم‌ترازی هستید.</p>
              {/if}
              <button class="btn-primary w-full text-sm" onclick={close}>تأیید</button>
            </div>
          {/if}
        {/if}
      </div>
    </div>
  </div>
{/if}

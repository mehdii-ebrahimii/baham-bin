<script lang="ts">
  import {
    Play, Pause, SkipBack, SkipForward, StepBack, StepForward, Volume2, VolumeX, Volume1, Maximize, Minimize,
    SlidersHorizontal, Users, MessageCircle, LoaderCircle, Lock,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatCountdown, actionLabel } from '../lib/format';
  import SeekBar from './SeekBar.svelte';

  const snap = $derived(app.snapshot!);
  const status = $derived(app.status);
  const phase = $derived(status?.phase ?? 'empty');
  const playing = $derived(phase === 'playing');
  const loading = $derived(phase === 'loading' || (status?.loading ?? false));
  const session = $derived(app.session);
  const manual = $derived(app.manual);
  const playlistLen = $derived(snap.playlist.length);

  let vol = $state(80);
  let draggingVol = $state(false);
  $effect(() => {
    if (!draggingVol) vol = snap.prefs.volume;
  });
  function commitVolume() {
    draggingVol = false;
    void app.control('volume', vol);
  }

  const dotTone = $derived.by(() => {
    switch (session?.phase) {
      case 'SYNCHRONIZED': return 'bg-emerald-400';
      case 'COUNTDOWN': case 'PREPARING': case 'READY': return 'bg-rose-400';
      case 'DEGRADED': case 'RESYNCING': case 'ERROR': return 'bg-amber-400';
      case 'RECONNECTING': case 'DISCONNECTED': return 'bg-slate-400';
      default: return 'bg-sky-400';
    }
  });
  const manualDot = $derived.by(() => {
    switch (manual?.state) {
      case 'armed': return 'bg-violet-400';
      case 'running': return 'bg-emerald-400';
      case 'missed': case 'suspended': return 'bg-amber-400';
      default: return 'bg-slate-400';
    }
  });
  const guestRestricted = $derived(app.mode === 'guest' && session != null && (
    session.controlMode === 'host_only' || session.controlMode === 'guest_view_only' || (session.controlMode === 'request_control' && !session.participants.find((p) => p.deviceId === snap.deviceId)?.controlGranted)
  ));
  const countdown = $derived(session?.countdown ?? null);

  // A single compact status chip, only when something needs attention. Normal playback shows none.
  const attention = $derived.by(() => {
    if (countdown) {
      return {
        text: `${actionLabel(countdown.action)} تا ${formatCountdown(countdown.remainingMs)}${countdown.byName ? ` · به درخواست ${countdown.byName}` : ''}`,
        tone: 'border-rose-400/30 bg-rose-500/15 text-rose-100 anim-pulse',
      };
    }
    if (session?.barrier) {
      return { text: `آماده‌سازی: ${session.barrier.ready.length}/${session.barrier.required.length}`, tone: 'border-rose-400/30 bg-rose-500/10 text-rose-100' };
    }
    if (guestRestricted) {
      return { text: 'کنترل با میزبان', tone: 'border-amber-400/25 bg-amber-500/10 text-amber-200' };
    }
    if (app.mode === 'manual_sync' && manual?.contract) {
      if (manual.state === 'armed') return { text: `شروع هم‌زمان تا ${formatCountdown(manual.remainingMs)}`, tone: 'border-violet-400/30 bg-violet-500/15 text-violet-100' };
      if (manual.state === 'missed') return { text: 'زمان شروع گذشته است', tone: 'border-amber-400/30 bg-amber-500/15 text-amber-100' };
      if (manual.state === 'suspended') return { text: 'هم‌ترازی معلق', tone: 'border-amber-400/30 bg-amber-500/15 text-amber-100' };
    }
    return null;
  });
  const watchPanelOpen = $derived(app.panel === 'together' || app.panel === 'manual' || app.panel === 'host_setup' || app.panel === 'join_setup');
</script>

<div class="px-4 pb-3 pt-2 sm:px-6">
  <div class="mx-auto max-w-3xl">
    <SeekBar />

    <div class="mt-1.5 flex items-center justify-center gap-0.5 sm:gap-1">
      {#if playlistLen > 1}
        <button class="icon-btn" aria-label="آیتم قبلی پلی‌لیست" title="قبلی" disabled={snap.playlistIndex <= 0} onclick={() => app.playlistPrev()}>
          <SkipBack size={18} aria-hidden="true" />
        </button>
      {/if}
      <button class="icon-btn" aria-label="۵ ثانیه عقب (فلش چپ)" title="−۵ ثانیه (←)" onclick={() => app.seekBy(-5000)}>
        <StepBack size={19} aria-hidden="true" />
      </button>
      <button
        class="mx-1 inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-full bg-[#e11d48] text-white shadow-lg shadow-rose-950/45 transition-colors hover:bg-[#f43f5e] active:bg-[#be123c] disabled:opacity-40"
        aria-label={playing ? 'توقف پخش (Space)' : 'پخش (Space)'}
        title={guestRestricted ? 'کنترل پخش در اختیار شما نیست' : playing ? 'توقف (Space)' : 'پخش (Space)'}
        onclick={() => app.togglePlay()}
      >
        {#if loading && !playing}
          <LoaderCircle size={20} class="anim-spin" aria-hidden="true" />
        {:else if playing}
          <Pause size={20} fill="currentColor" aria-hidden="true" />
        {:else}
          <Play size={20} fill="currentColor" class="translate-x-[1px]" aria-hidden="true" />
        {/if}
      </button>
      <button class="icon-btn" aria-label="۵ ثانیه جلو (فلش راست)" title="+۵ ثانیه (→)" onclick={() => app.seekBy(5000)}>
        <StepForward size={19} aria-hidden="true" />
      </button>
      {#if playlistLen > 1}
        <button class="icon-btn" aria-label="آیتم بعدی پلی‌لیست" title="بعدی" disabled={snap.playlistIndex >= playlistLen - 1} onclick={() => app.playlistNext()}>
          <SkipForward size={18} aria-hidden="true" />
        </button>
      {/if}

      <span class="mx-1.5 hidden h-6 w-px bg-white/10 sm:block" aria-hidden="true"></span>

      <!-- Volume: mute button + slim slider revealed on hover/focus -->
      <div class="group/vol flex items-center">
        <button class="icon-btn" aria-label={snap.prefs.muted ? 'باز کردن صدا (M)' : 'بی‌صدا (M)'} title={snap.prefs.muted ? 'باز کردن صدا (M)' : 'بی‌صدا (M)'} onclick={() => app.toggleMute()}>
          {#if snap.prefs.muted || snap.prefs.volume <= 0}
            <VolumeX size={19} aria-hidden="true" />
          {:else if snap.prefs.volume < 45}
            <Volume1 size={19} aria-hidden="true" />
          {:else}
            <Volume2 size={19} aria-hidden="true" />
          {/if}
        </button>
        <div class="hidden w-0 items-center overflow-hidden opacity-0 transition-all duration-200 group-hover/vol:w-20 group-hover/vol:opacity-100 group-focus-within/vol:w-20 group-focus-within/vol:opacity-100 sm:flex" dir="ltr">
          <input
            class="rng mx-2 w-16"
            type="range"
            min="0"
            max="100"
            step="1"
            aria-label="میزان صدا"
            value={vol}
            onpointerdown={() => (draggingVol = true)}
            oninput={(e) => (vol = Number((e.currentTarget as HTMLInputElement).value))}
            onchange={commitVolume}
            onpointerup={commitVolume}
          />
        </div>
      </div>

      <button class="icon-btn" aria-label="تنظیمات پخش" title="تنظیمات" aria-expanded={app.sheet === 'settings'}
        class:icon-btn-on={app.sheet === 'settings'} onclick={() => app.toggleSheet('settings')}>
        <SlidersHorizontal size={19} aria-hidden="true" />
      </button>

      <!-- One unified watch-together / manual-sync button -->
      <button class="icon-btn relative" aria-label={app.engaged ? 'اطلاعات و تنظیمات نشست' : 'هم‌تماشا'} title="هم‌تماشا"
        aria-expanded={watchPanelOpen} class:icon-btn-on={watchPanelOpen}
        onclick={() => app.openTogetherFlow()}>
        <Users size={19} aria-hidden="true" />
        {#if app.engaged}
          <span class="absolute end-2 top-2 h-2 w-2 rounded-full {app.mode === 'manual_sync' ? manualDot : dotTone}"></span>
        {/if}
      </button>

      {#if app.inSession}
        <button class="icon-btn relative" aria-label={app.chatUnread > 0 && !app.chatOpen ? `چت نشست (${app.chatUnread} پیام جدید)` : 'چت نشست'} title="چت"
          aria-expanded={app.chatOpen} class:icon-btn-on={app.chatOpen} onclick={() => app.toggleChat()}>
          <MessageCircle size={19} aria-hidden="true" />
          {#if app.chatUnread > 0 && !app.chatOpen}
            <span class="ltr tnum absolute end-0.5 top-0.5 min-w-4 rounded-full bg-[#e11d48] px-1 text-[10px] font-semibold leading-4 text-white">{app.chatUnread > 9 ? '9+' : app.chatUnread}</span>
          {/if}
        </button>
      {/if}

      <span class="mx-1.5 hidden h-6 w-px bg-white/10 sm:block" aria-hidden="true"></span>

      <button class="icon-btn" aria-label={app.fullscreen ? 'خروج از تمام‌صفحه (F)' : 'تمام‌صفحه (F)'} title={app.fullscreen ? 'خروج از تمام‌صفحه (F)' : 'تمام‌صفحه (F)'} onclick={() => app.toggleFullscreen()}>
        {#if app.fullscreen}<Minimize size={19} aria-hidden="true" />{:else}<Maximize size={19} aria-hidden="true" />{/if}
      </button>
    </div>

    {#if attention}
      <div class="mt-1.5 flex justify-center">
        <span class="chip !py-0.5 text-[11px] tnum {attention.tone}">
          {#if guestRestricted && !countdown && !session?.barrier}<Lock size={11} aria-hidden="true" />{/if}
          {attention.text}
        </span>
      </div>
    {/if}
  </div>
</div>

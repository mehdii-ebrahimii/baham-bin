<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import { Play, TriangleAlert, LoaderCircle } from 'lucide-svelte';
  import { app } from './lib/store.svelte';
  import Home from './components/Home.svelte';
  import PlayerView from './components/PlayerView.svelte';
  import DiagnosticsView from './components/DiagnosticsView.svelte';
  import SettingsView from './components/SettingsView.svelte';
  import LibraryView from './components/LibraryView.svelte';
  import Toasts from './components/Toasts.svelte';
  import Dialogs from './components/Dialogs.svelte';
  import TogetherModal from './components/TogetherModal.svelte';
  import TailscaleInstallModal from './components/TailscaleInstallModal.svelte';

  const RATES = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 3];

  let audioCtx: AudioContext | null = null;
  function beep(freq = 880, durMs = 85, gainVal = 0.05) {
    try {
      const Ctor = window.AudioContext ?? (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (!Ctor) return;
      if (!audioCtx) audioCtx = new Ctor();
      if (audioCtx.state === 'suspended') void audioCtx.resume();
      const o = audioCtx.createOscillator();
      const g = audioCtx.createGain();
      o.type = 'sine';
      o.frequency.value = freq;
      const t = audioCtx.currentTime;
      g.gain.setValueAtTime(gainVal, t);
      g.gain.exponentialRampToValueAtTime(0.0001, t + durMs / 1000);
      o.connect(g);
      g.connect(audioCtx.destination);
      o.start(t);
      o.stop(t + durMs / 1000 + 0.03);
    } catch {
      /* audio is optional */
    }
  }

  // Countdown beeps (optional, per user preference) — driven by real countdown data only.
  let lastCountSec = -1;
  let lastManualSec = -1;
  let lastManualState = '';
  $effect(() => {
    const snap = app.snapshot;
    if (!snap) return;
    const cd = snap.session?.countdown;
    if (cd && cd.remainingMs > 0 && cd.remainingMs <= 5500) {
      const sec = Math.ceil(cd.remainingMs / 1000);
      if (sec !== lastCountSec) {
        lastCountSec = sec;
        if (snap.prefs.countdownSound) beep(880, 80, 0.045);
      }
    } else {
      lastCountSec = -1;
    }
    const m = snap.manual;
    if (m.state === 'armed' && m.remainingMs > 0 && m.remainingMs <= 5500) {
      const sec = Math.ceil(m.remainingMs / 1000);
      if (sec !== lastManualSec) {
        lastManualSec = sec;
        if (snap.prefs.manualSound) beep(880, 80, 0.045);
      }
    } else {
      lastManualSec = -1;
    }
    if (lastManualState === 'armed' && m.state === 'running') {
      if (snap.prefs.manualSound) beep(1320, 220, 0.06);
    }
    lastManualState = m.state;
  });

  function isTyping(e: KeyboardEvent): boolean {
    const t = e.target as HTMLElement | null;
    if (!t) return false;
    const tag = t.tagName;
    return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || t.isContentEditable;
  }

  function stepRate(dir: 1 | -1) {
    const cur = app.snapshot?.baseRate ?? 1;
    let idx = RATES.findIndex((r) => Math.abs(r - cur) < 0.001);
    if (idx < 0) idx = RATES.findIndex((r) => r >= cur);
    if (idx < 0) idx = RATES.length - 1;
    const next = RATES[Math.min(RATES.length - 1, Math.max(0, idx + dir))];
    void app.setRate(next);
  }

  function onKey(e: KeyboardEvent) {
    if (isTyping(e)) return;
    const k = e.key;
    if (k === 'Escape') {
      if (app.dialog !== 'none') { app.closeDialog(); return; }
      if (app.sheet !== 'none') { app.closeSheet(); return; }
      if (app.chatOpen) { app.toggleChat(); return; }
      if (app.fullscreen) { void app.setFullscreen(false); return; }
      if (app.view === 'player' && app.panel !== 'none') { app.panel = 'none'; return; }
      return;
    }
    if (app.dialog !== 'none') return;
    if (k === '?') { e.preventDefault(); app.openDialog('shortcuts'); return; }
    if (app.view !== 'player') return;
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    switch (k) {
      case ' ':
      case 'k':
      case 'K':
        e.preventDefault();
        void app.togglePlay();
        break;
      case 'ArrowLeft':
        e.preventDefault();
        void app.seekBy(e.shiftKey ? -30000 : -5000);
        break;
      case 'ArrowRight':
        e.preventDefault();
        void app.seekBy(e.shiftKey ? 30000 : 5000);
        break;
      case 'ArrowUp':
        e.preventDefault();
        void app.control('volume_delta', 5);
        break;
      case 'ArrowDown':
        e.preventDefault();
        void app.control('volume_delta', -5);
        break;
      case 'm':
      case 'M':
        void app.toggleMute();
        break;
      case 'f':
      case 'F':
        void app.toggleFullscreen();
        break;
      case 's':
      case 'S':
        void app.toggleSubtitles();
        break;
      case 'a':
      case 'A':
        void app.control('cycle_audio');
        break;
      case 'c':
      case 'C':
        void app.control('cycle_sub');
        break;
      case '[':
        stepRate(-1);
        break;
      case ']':
        stepRate(1);
        break;
      case ',':
        if (app.status?.phase === 'paused') void app.stepFrame(-1);
        break;
      case '.':
        if (app.status?.phase === 'paused') void app.stepFrame(1);
        break;
      default:
        break;
    }
  }

  onMount(() => {
    void app.init();
    window.addEventListener('keydown', onKey);
    const ctxHandler = (e: MouseEvent) => {
      // Right click on the webview chrome never opens a browser menu inside the app.
      if (!(e.target as HTMLElement | null)?.closest('input, textarea')) e.preventDefault();
    };
    window.addEventListener('contextmenu', ctxHandler);
    (window as unknown as { __ctxHandler?: (e: MouseEvent) => void }).__ctxHandler = ctxHandler;
  });
  onDestroy(() => {
    window.removeEventListener('keydown', onKey);
    const h = (window as unknown as { __ctxHandler?: (e: MouseEvent) => void }).__ctxHandler;
    if (h) window.removeEventListener('contextmenu', h);
  });
</script>

{#if !app.ready}
  <div class="flex h-full w-full flex-col items-center justify-center gap-4 bg-black p-6 text-center">
    {#if app.appError}
      <TriangleAlert size={34} class="text-amber-300" aria-hidden="true" />
      <h1 class="text-lg font-semibold text-white">راه‌اندازی هم‌بین ممکن نشد</h1>
      <p class="max-w-md text-sm leading-7 text-slate-400">{app.appError}</p>
    {:else}
      <div class="grid h-16 w-16 place-items-center rounded-3xl bg-gradient-to-br from-[#e11d48] to-[#9f1239] shadow-xl shadow-rose-950/40">
        <Play size={28} fill="currentColor" class="translate-x-[1px] text-white" aria-hidden="true" />
      </div>
      <div class="flex items-center gap-2 text-sm text-slate-400"><LoaderCircle size={16} class="anim-spin" aria-hidden="true" /> در حال آماده‌سازی هم‌بین…</div>
    {/if}
  </div>
{:else}
  <div class="h-full w-full bg-black text-slate-50" dir="rtl">
    {#if app.view === 'home'}
      <Home />
    {:else if app.view === 'player'}
      <PlayerView />
    {:else if app.view === 'diagnostics'}
      <DiagnosticsView />
    {:else if app.view === 'settings'}
      <SettingsView />
    {:else if app.view === 'library'}
      <LibraryView />
    {/if}
  </div>
  {#if app.view !== 'player'}
    <Toasts />
  {/if}
  <Dialogs />
  <TogetherModal />
  <TailscaleInstallModal />
{/if}

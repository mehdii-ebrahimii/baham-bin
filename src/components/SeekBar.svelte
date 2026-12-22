<script lang="ts">
  import { app } from '../lib/store.svelte';
  import { formatTime } from '../lib/format';

  let bar: HTMLDivElement;
  let dragging = $state(false);
  let dragMs = $state<number | null>(null);

  const dur = $derived(app.durationMs ?? 0);
  const live = $derived(!!app.media?.isLive || app.media?.seekable === false);
  const pos = $derived(dragMs ?? Math.min(app.positionMs, dur || app.positionMs));
  const bufEnd = $derived(app.bufferedEndMs ?? 0);
  const pct = $derived(dur > 0 ? Math.min(100, Math.max(0, (pos / dur) * 100)) : 0);
  const bufPct = $derived(dur > 0 ? Math.min(100, Math.max(0, (bufEnd / dur) * 100)) : 0);

  function msFromEvent(e: PointerEvent): number {
    const r = bar.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (e.clientX - r.left) / Math.max(1, r.width)));
    return ratio * dur;
  }
  function down(e: PointerEvent) {
    if (dur <= 0 || live) return;
    dragging = true;
    dragMs = msFromEvent(e);
    bar.setPointerCapture(e.pointerId);
  }
  function move(e: PointerEvent) {
    if (!dragging) return;
    dragMs = msFromEvent(e);
  }
  function up(e: PointerEvent) {
    if (!dragging) return;
    dragging = false;
    const target = msFromEvent(e);
    dragMs = null;
    void app.seekTo(target);
  }
  function keydown(e: KeyboardEvent) {
    if (dur <= 0 || live) return;
    let delta = 0;
    if (e.key === 'ArrowLeft') delta = e.shiftKey ? -30000 : -5000;
    else if (e.key === 'ArrowRight') delta = e.shiftKey ? 30000 : 5000;
    else if (e.key === 'ArrowUp') delta = 30000;
    else if (e.key === 'ArrowDown') delta = -30000;
    if (delta !== 0) {
      e.preventDefault();
      e.stopPropagation();
      void app.seekBy(delta);
    }
  }
</script>

<div class="flex items-center gap-3">
  <span class="ltr tnum w-[74px] shrink-0 text-end text-xs text-slate-300" aria-label="زمان فعلی">{formatTime(pos, dur >= 3600000)}</span>
  {#if live}
    <div class="flex h-6 flex-1 items-center justify-center gap-2 rounded-full bg-rose-500/10 text-xs text-rose-200">
      <span class="h-2 w-2 rounded-full bg-rose-400 anim-pulse"></span> پخش زنده — پیمایش و همگام‌سازی زمانی غیرفعال است
    </div>
  {:else}
    <div
      bind:this={bar}
      role="slider"
      tabindex="0"
      aria-label="نوار پیشرفت پخش"
      aria-valuemin={0}
      aria-valuemax={Math.round(dur)}
      aria-valuenow={Math.round(pos)}
      aria-valuetext={`${formatTime(pos, false)} از ${formatTime(dur, false)}`}
      dir="ltr"
      class="group relative flex h-8 flex-1 cursor-pointer touch-none items-center"
      onpointerdown={down}
      onpointermove={move}
      onpointerup={up}
      onpointercancel={() => { dragging = false; dragMs = null; }}
      onkeydown={keydown}
    >
      <div class="relative h-1.5 w-full overflow-hidden rounded-full bg-white/12 transition-[height] group-hover:h-2">
        <div class="absolute inset-y-0 left-0 rounded-full bg-white/20" style={`width:${bufPct}%`}></div>
        <div class="absolute inset-y-0 left-0 rounded-full bg-[#e11d48]" style={`width:${pct}%`}></div>
      </div>
      <div
        class="pointer-events-none absolute top-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-white shadow-md shadow-black/50 transition-opacity {dragging ? 'opacity-100' : 'opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100'}"
        style={`left:${pct}%`}
      ></div>
      {#if dragging && dragMs != null}
        <div class="pointer-events-none absolute -top-7 -translate-x-1/2 rounded-lg bg-black/90 px-2 py-0.5 text-xs text-white tnum shadow-lg" style={`left:${pct}%`}>
          {formatTime(dragMs, dur >= 3600000)}
        </div>
      {/if}
    </div>
  {/if}
  <span class="ltr tnum w-[74px] shrink-0 text-start text-xs text-slate-400" aria-label="مدت فیلم">{dur > 0 ? formatTime(dur, dur >= 3600000) : '--:--'}</span>
</div>

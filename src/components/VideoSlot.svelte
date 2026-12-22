<script lang="ts">
  // Reports the rectangle of the webview area where the native video should be shown.
  // The Rust side moves the X11 child window (libmpv `wid`) to exactly this rectangle.
  import { onMount, tick } from 'svelte';
  import { api } from '../lib/api';

  let { visible = true }: { visible?: boolean } = $props();
  let el: HTMLDivElement;
  let lastKey = '';

  function report() {
    if (!el) return;
    const r = el.getBoundingClientRect();
    const show = visible && r.width >= 2 && r.height >= 2;
    // CSS pixels → physical pixels: the webview's devicePixelRatio is the authoritative
    // conversion (under fractional desktop scaling, e.g. 105% on GNOME, Tauri's window
    // scale_factor reports 1.0 while the webview really renders at 1.05).
    const dpr = window.devicePixelRatio || 1;
    const key = `${Math.round(r.left)},${Math.round(r.top)},${Math.round(r.width)},${Math.round(r.height)},${show},${dpr}`;
    if (key === lastKey) return;
    lastKey = key;
    api.setVideoSurface(r.left, r.top, r.width, r.height, show, dpr).catch(() => {});
  }

  onMount(() => {
    const ro = new ResizeObserver(() => report());
    ro.observe(el);
    window.addEventListener('resize', report);
    const iv = setInterval(report, 500);
    report();
    return () => {
      ro.disconnect();
      window.removeEventListener('resize', report);
      clearInterval(iv);
      api.setVideoSurface(0, 0, 2, 2, false, window.devicePixelRatio || 1).catch(() => {});
    };
  });

  $effect(() => {
    void visible;
    void tick().then(report);
  });
</script>

<div bind:this={el} class="absolute inset-0 bg-black" aria-hidden="true"></div>

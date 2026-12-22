<script lang="ts">
  import type { ChartPoint } from '../lib/types';

  interface Props {
    points: ChartPoint[];
    label: string;
    color?: string;
    unit?: string;
    /** Center the Y axis around zero (for signed drift values). */
    symmetric?: boolean;
  }
  let { points, label, color = '#fb7185', unit = 'ms', symmetric = false }: Props = $props();
  const W = 600;
  const H = 120;

  const view = $derived.by(() => {
    if (!points || points.length === 0) return null;
    const values = points.map((p) => p.valueMs).filter((v) => isFinite(v));
    if (values.length === 0) return null;
    let min = Math.min(...values);
    let max = Math.max(...values);
    if (symmetric) {
      const m = Math.max(Math.abs(min), Math.abs(max), 5);
      min = -m;
      max = m;
    }
    if (max - min < 1e-6) {
      max += 1;
      min -= 1;
    }
    const pad = (max - min) * 0.1;
    min -= pad;
    max += pad;
    const t0 = points[0].tMs;
    const t1 = points[points.length - 1].tMs;
    const span = Math.max(1, t1 - t0);
    const sx = (t: number) => ((t - t0) / span) * W;
    const sy = (v: number) => H - ((v - min) / (max - min)) * H;
    const path = points.map((p, i) => `${i === 0 ? 'M' : 'L'}${sx(p.tMs).toFixed(1)},${sy(p.valueMs).toFixed(1)}`).join(' ');
    const zeroY = symmetric ? sy(0) : null;
    return { min, max, path, zeroY, last: values[values.length - 1], count: points.length, durationS: span / 1000 };
  });
</script>

<div class="rounded-2xl border border-white/8 bg-[#0c0c0d] p-4">
  <div class="mb-2 flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
    <p class="text-xs font-medium text-slate-200">{label}</p>
    {#if view}
      <p class="ltr tnum text-[11px] text-slate-400">last {view.last.toFixed(1)} {unit} · range {view.min.toFixed(0)}…{view.max.toFixed(0)} {unit} · {view.count} samples · {view.durationS.toFixed(0)}s</p>
    {/if}
  </div>
  {#if !view}
    <div class="flex h-[120px] items-center justify-center text-xs text-slate-600">هنوز نمونهٔ واقعی ثبت نشده است.</div>
  {:else}
    <div dir="ltr"><svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" class="h-[120px] w-full" role="img" aria-label={label}>
      {#if view.zeroY != null}
        <line x1="0" x2={W} y1={view.zeroY} y2={view.zeroY} stroke="rgba(255,255,255,0.16)" stroke-dasharray="4 4" stroke-width="1" vector-effect="non-scaling-stroke" />
      {/if}
      <path d={`${view.path} L ${W},${H} L 0,${H} Z`} fill={color} opacity="0.10" />
      <path d={view.path} fill="none" stroke={color} stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke" />
    </svg></div>
  {/if}
</div>

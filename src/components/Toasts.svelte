<script lang="ts">
  import { CircleCheck, CircleX, Info, TriangleAlert, X } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';

  let { inline = false }: { inline?: boolean } = $props();
  const icons = { success: CircleCheck, error: CircleX, warning: TriangleAlert, info: Info } as const;
  const tones = {
    success: 'border-emerald-400/25 bg-emerald-950/70 text-emerald-100',
    error: 'border-rose-400/30 bg-rose-950/75 text-rose-50',
    warning: 'border-amber-400/30 bg-amber-950/70 text-amber-50',
    info: 'border-white/12 bg-[#141418]/95 text-slate-100',
  } as const;
  const latest = $derived(app.notices.slice(-2));
</script>

{#if inline}
  {#if latest.length}
    <div class="flex flex-col gap-1.5 px-4 pt-2" role="status" aria-live="polite">
      {#each latest as n (n.id)}
        {@const kind = (n.kind in icons ? n.kind : 'info') as keyof typeof icons}
        {@const Icon = icons[kind]}
        <div class="anim-toast flex items-center gap-2.5 rounded-xl border px-3 py-1.5 text-[13px] {tones[kind]}">
          <Icon size={16} class="shrink-0" aria-hidden="true" />
          <span class="min-w-0 flex-1">{n.message}</span>
          <button class="icon-btn !h-7 !w-7 !rounded-lg" aria-label="بستن اعلان" onclick={() => app.dismissNotice(n.id)}>
            <X size={14} aria-hidden="true" />
          </button>
        </div>
      {/each}
    </div>
  {/if}
{:else}
  <div class="pointer-events-none fixed inset-x-0 top-4 z-50 flex flex-col items-center gap-2 px-4" role="status" aria-live="polite">
    {#each latest as n (n.id)}
      {@const kind = (n.kind in icons ? n.kind : 'info') as keyof typeof icons}
      {@const Icon = icons[kind]}
      <div class="anim-toast pointer-events-auto flex max-w-xl items-center gap-2.5 rounded-2xl border px-4 py-2.5 text-sm shadow-2xl shadow-black/60 backdrop-blur {tones[kind]}">
        <Icon size={18} class="shrink-0" aria-hidden="true" />
        <span class="min-w-0 flex-1">{n.message}</span>
        <button class="icon-btn !h-8 !w-8 !rounded-lg" aria-label="بستن اعلان" onclick={() => app.dismissNotice(n.id)}>
          <X size={15} aria-hidden="true" />
        </button>
      </div>
    {/each}
  </div>
{/if}

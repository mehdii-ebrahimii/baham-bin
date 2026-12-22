<script lang="ts">
  import type { Snippet } from 'svelte';
  import { ChevronDown, SlidersHorizontal } from 'lucide-svelte';

  let { title = 'پیشرفته', children }: { title?: string; children: Snippet } = $props();
  let open = $state(false);
</script>

<div class="border-t border-white/8 pt-1">
  <button
    type="button"
    class="flex w-full items-center justify-between gap-2 rounded-xl px-1 py-2.5 text-xs font-medium text-slate-300 transition-colors hover:text-white"
    aria-expanded={open}
    onclick={() => (open = !open)}
  >
    <span class="flex items-center gap-1.5"><SlidersHorizontal size={14} aria-hidden="true" /> {title}</span>
    <ChevronDown size={15} class={open ? 'rotate-180 transition-transform' : 'transition-transform'} aria-hidden="true" />
  </button>
  {#if open}
    <div class="anim-fade space-y-4 pb-1 pt-2">{@render children()}</div>
  {/if}
</div>

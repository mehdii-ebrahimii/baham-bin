<script lang="ts">
  import { app } from '../lib/store.svelte';
  import TogetherHost from './TogetherHost.svelte';
  import TogetherGuest from './TogetherGuest.svelte';
  import { Radio, LogIn } from 'lucide-svelte';
</script>

{#if app.mode === 'host' && app.session}
  <TogetherHost />
{:else if app.mode === 'guest' && app.session}
  <TogetherGuest />
{:else}
  <div class="flex h-full flex-col p-4">
    <p class="mb-3 text-sm font-semibold text-white">هم‌تماشا</p>
    <p class="text-xs leading-6 text-slate-400">نشست شبکه‌ای فعالی نیست. می‌توانید نشستی بسازید و میزبانی کنید یا با دعوت‌نامهٔ دوستتان وارد شوید.</p>
    <div class="mt-4 grid gap-2">
      <button class="btn-primary text-sm" onclick={() => app.openDialog('host')}><Radio size={16} aria-hidden="true" /> میزبانی نشست</button>
      <button class="btn-soft text-sm" onclick={() => app.openDialog('join')}><LogIn size={16} aria-hidden="true" /> ورود به نشست</button>
    </div>
  </div>
{/if}

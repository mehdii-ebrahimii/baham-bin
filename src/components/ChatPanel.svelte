<script lang="ts">
  import { X, MessageCircle, Send } from 'lucide-svelte';
  import { tick } from 'svelte';
  import { app } from '../lib/store.svelte';
  import { REACTION_KINDS, reactionEmoji } from '../lib/format';

  const snap = $derived(app.snapshot!);
  const session = $derived(app.session);
  const canSend = $derived(!!session && session.authAccepted === true);
  const messages = $derived(app.chatMessages);

  let draft = $state('');
  let sending = $state(false);
  let listEl: HTMLDivElement | undefined = $state();
  let stick = true;

  function onScroll() {
    if (!listEl) return;
    stick = listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight < 40;
  }
  $effect(() => {
    void messages.length;
    if (stick) {
      void tick().then(() => {
        if (listEl) listEl.scrollTop = listEl.scrollHeight;
      });
    }
  });

  function isOwn(fromDeviceId: string | null): boolean {
    return !!fromDeviceId && fromDeviceId === snap.deviceId;
  }
  async function send() {
    if (!canSend || sending) return;
    const text = draft.trim();
    if (!text) return;
    sending = true;
    const ok = await app.sendChat(text);
    sending = false;
    if (ok) draft = '';
  }
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      void send();
    }
  }
  function react(kind: string) {
    void app.react(kind);
  }
</script>

<!-- Right sidebar: [chat column][emoji rail] in RTL puts the rail on the left edge of the chat -->
<div class="flex h-full min-h-0">
  <div class="flex min-w-0 flex-1 flex-col">
    <div class="flex items-center justify-between gap-2 border-b border-white/8 px-4 py-3">
      <div class="flex items-center gap-2">
        <span class="grid h-8 w-8 place-items-center rounded-lg bg-[#e11d48]/15 text-[#fb7185]"><MessageCircle size={16} aria-hidden="true" /></span>
        <div>
          <p class="text-sm font-semibold text-white">چت</p>
          <p class="text-[11px] text-slate-500">فقط اعضای این نشست</p>
        </div>
      </div>
      <button class="icon-btn !h-9 !w-9" aria-label="بستن چت" onclick={() => app.toggleChat()}><X size={17} aria-hidden="true" /></button>
    </div>

    <div bind:this={listEl} onscroll={onScroll} class="min-h-0 flex-1 space-y-2.5 overflow-y-auto px-4 py-3" role="log" aria-live="polite" aria-label="پیام‌های چت">
      {#if messages.length === 0}
        <p class="pt-6 text-center text-xs leading-6 text-slate-500">هنوز پیامی نیست؛ اولین پیام را بفرستید.</p>
      {/if}
      {#each messages as m, i (i)}
        {@const own = isOwn(m.fromDeviceId)}
        <div class="select-text">
          <p class="mb-0.5 text-[11px] font-medium {own ? 'text-[#fb7185]' : 'text-slate-400'}">
            {own ? 'شما' : (m.fromName || 'مهمان')}
          </p>
          <p class="whitespace-pre-wrap break-words text-[13px] leading-6 {own ? 'text-rose-50' : 'text-slate-100'}" dir="auto">{m.text}</p>
        </div>
      {/each}
    </div>

    <div class="border-t border-white/8 p-3">
      {#if !canSend}
        <p class="mb-2 text-[11px] leading-5 text-slate-500">پس از اتصال به نشست می‌توانید پیام بفرستید.</p>
      {/if}
      <div class="flex items-end gap-2">
        <textarea
          class="input max-h-24 min-h-10 flex-1 resize-none py-2 text-[13px] leading-6"
          rows="1"
          maxlength="500"
          placeholder={canSend ? 'پیام…' : 'در انتظار اتصال…'}
          aria-label="متن پیام"
          disabled={!canSend}
          bind:value={draft}
          onkeydown={onKeydown}
        ></textarea>
        <button class="icon-btn !h-10 !w-10 shrink-0 bg-[#e11d48] text-white hover:bg-[#f43f5e] disabled:opacity-40" aria-label="ارسال پیام" title="ارسال (Enter)"
          disabled={!canSend || !draft.trim() || sending} onclick={send}>
          <Send size={17} class="rotate-180" aria-hidden="true" />
        </button>
      </div>
    </div>
  </div>

  <!-- Vertical emoji rail on the left edge of the chat -->
  <div class="flex w-12 shrink-0 flex-col items-center gap-1 border-s border-white/8 bg-black/20 py-2.5" role="group" aria-label="واکنش‌ها">
    {#each REACTION_KINDS as k}
      <button class="grid h-10 w-10 place-items-center rounded-xl text-[20px] leading-none transition-transform hover:scale-110 hover:bg-white/8 active:scale-95"
        aria-label={`واکنش ${reactionEmoji(k)}`} title="واکنش" onclick={() => react(k)}>
        <span aria-hidden="true">{reactionEmoji(k)}</span>
      </button>
    {/each}
  </div>
</div>

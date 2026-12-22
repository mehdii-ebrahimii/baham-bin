<script lang="ts">
  import { X, LogIn } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';

  let joinHost = $state('');
  let joinPort = $state('');
  let joinSession = $state('');
  let joinToken = $state('');
  let joinTls = $state(false);
  let busy = $state(false);

  async function submit() {
    if (!joinHost.trim() || !joinSession.trim() || !joinToken.trim()) {
      app.notify('warning', 'نشانی میزبان، شناسهٔ نشست و توکن را کامل وارد کنید.');
      return;
    }
    busy = true;
    await app.guestJoin({
      host: joinHost.trim(),
      port: joinPort.trim() ? Number(joinPort) : null,
      sessionId: joinSession.trim(),
      token: joinToken.trim(),
      tls: joinTls,
    });
    busy = false;
  }
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-teal-500/15 text-teal-300"><LogIn size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">اتصال دستی به نشست</p>
        <p class="text-[11px] text-slate-500">Tailscale IP / MagicDNS / LAN</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-3 p-4">
    <div class="grid grid-cols-3 gap-2">
      <div class="col-span-2">
        <label class="label" for="js-host">نشانی میزبان</label>
        <input id="js-host" class="input ltr text-xs" dir="ltr" placeholder="100.101.102.103 یا my-pc.tailnet.ts.net یا 192.168.1.20" bind:value={joinHost} />
      </div>
      <div>
        <label class="label" for="js-port">پورت</label>
        <input id="js-port" class="input ltr tnum text-center" dir="ltr" placeholder="47821" bind:value={joinPort} />
      </div>
    </div>
    <div>
      <label class="label" for="js-session">شناسهٔ نشست</label>
      <input id="js-session" class="input ltr text-xs" dir="ltr" placeholder="BB-XXXX-XXXX" bind:value={joinSession} />
    </div>
    <div>
      <label class="label" for="js-token">توکن دعوت</label>
      <input id="js-token" class="input ltr font-mono text-xs" dir="ltr" autocomplete="off" spellcheck="false" bind:value={joinToken} />
    </div>
    <label class="flex items-center gap-2 text-xs text-slate-300">
      <input type="checkbox" class="h-4 w-4 accent-[#e11d48]" bind:checked={joinTls} /> اتصال امن wss:// (در صورت پیکربندی TLS روی میزبان)
    </label>
    <button class="btn-primary w-full text-sm" disabled={busy} onclick={submit}>
      <LogIn size={16} aria-hidden="true" /> {busy ? 'در حال اتصال…' : 'ورود به نشست'}
    </button>
    <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-[11px] leading-6 text-slate-400">
      <p>• ویدیو و فایل‌های شما هرگز از طریق پروتکل هم‌گام‌سازی قابل خواندن یا اجرا نیستند؛ فقط موقعیت پخش، زمان و مشخصات فنی فیلم رد و بدل می‌شود.</p>
      <p>• پس از اتصال، میزبان درخواست شما را تأیید یا رد می‌کند.</p>
      <p>• برای دوستان خارج از شبکهٔ محلی، هر دو دستگاه باید در یک tailnet باشند (Tailscale).</p>
    </div>
  </div>
</div>

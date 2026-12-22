<script lang="ts">
  import { onMount } from 'svelte';
  import { X, Radio, Check, ShieldCheck, TriangleAlert, Download, LogIn } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import type { ControlMode, BufferingPolicy } from '../lib/types';

  const snap = $derived(app.snapshot!);
  let bindChoice = $state('auto');
  let hostPort = $state(47821);
  let hostMode = $state<ControlMode>('shared');
  let hostBuf = $state<BufferingPolicy>('strict');
  let hostAuto = $state(false);
  let busy = $state(false);

  onMount(() => {
    hostPort = snap.prefs.port;
    hostMode = snap.prefs.controlMode;
    hostBuf = snap.prefs.bufferingPolicy;
    hostAuto = snap.prefs.autoApproveGuests;
    void app.refreshNetwork();
  });

  const ts = $derived(app.net?.tailscale ?? snap?.tailscale ?? null);
  const lan = $derived(app.net?.lan ?? []);
  const tsIfaces = $derived((app.net?.interfaces ?? []).filter((i) => i.isTailscale));
  const tsReady = $derived(!!ts && ts.state === 'running' && !!ts.selfIp);
  const tsHintText = $derived(app.net?.hint ?? ts?.hint ?? 'Tailscale در دسترس نیست');
  const modes: { v: ControlMode; label: string }[] = [
    { v: 'host_only', label: 'فقط میزبان' }, { v: 'shared', label: 'مشترک' }, { v: 'request_control', label: 'با درخواست کنترل' }, { v: 'guest_view_only', label: 'فقط تماشا' },
  ];

  async function submit() {
    busy = true;
    await app.hostStart({ bindIp: bindChoice, port: Number(hostPort) || null, controlMode: hostMode, bufferingPolicy: hostBuf, autoApprove: hostAuto });
    busy = false;
  }
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-[#e11d48]/15 text-[#fb7185]"><Radio size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">تنظیمات میزبانی</p>
        <p class="text-[11px] text-slate-500">سرور فقط روی نشانی خصوصی انتخاب‌شده</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-4 p-4">
    <div>
      <p class="label">نشانی Bind سرور (هیچ‌گاه روی 0.0.0.0 یا نشانی عمومی Bind نمی‌شود)</p>
      <div class="space-y-1.5" role="radiogroup" aria-label="نشانی Bind">
        <button class="flex w-full items-start gap-2.5 rounded-xl border p-2.5 text-start text-xs {bindChoice === 'auto' ? 'border-[#fb7185]/50 bg-[#e11d48]/12 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
          role="radio" aria-checked={bindChoice === 'auto'} onclick={() => (bindChoice = 'auto')}>
          <span class="mt-0.5">{#if bindChoice === 'auto'}<Check size={14} class="text-rose-300" aria-hidden="true" />{/if}</span>
          <span><span class="block font-medium">خودکار</span><span class="block text-slate-400">اگر Tailscale متصل باشد Tailscale، وگرنه شبکهٔ محلی خصوصی، وگرنه Loopback.</span></span>
        </button>
        <button class="flex w-full items-start gap-2.5 rounded-xl border p-2.5 text-start text-xs {bindChoice === 'tailscale' ? 'border-[#fb7185]/50 bg-[#e11d48]/12 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'} disabled:opacity-50"
          role="radio" aria-checked={bindChoice === 'tailscale'} disabled={!tsReady} onclick={() => (bindChoice = 'tailscale')}>
          <span class="mt-0.5">{#if bindChoice === 'tailscale'}<Check size={14} class="text-rose-300" aria-hidden="true" />{/if}</span>
          <span><span class="block font-medium">Tailscale <span class="ltr tnum text-slate-400">{tsReady ? ts?.selfIp : '(متصل نیست)'}</span></span>
            <span class="block text-slate-400">{tsReady ? (ts?.selfDnsName ? `MagicDNS: ${ts.selfDnsName} — رمزنگاری‌شده و فقط داخل tailnet شما` : 'رمزنگاری‌شده و فقط داخل tailnet شما') : tsHintText}</span></span>
        </button>
        {#each lan as i (i.name + i.ip)}
          <button class="flex w-full items-start gap-2.5 rounded-xl border p-2.5 text-start text-xs {bindChoice === String(i.ip) ? 'border-[#fb7185]/50 bg-[#e11d48]/12 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
            role="radio" aria-checked={bindChoice === String(i.ip)} onclick={() => (bindChoice = String(i.ip))}>
            <span class="mt-0.5">{#if bindChoice === String(i.ip)}<Check size={14} class="text-rose-300" aria-hidden="true" />{/if}</span>
            <span><span class="block font-medium">شبکهٔ محلی — <span class="ltr tnum">{String(i.ip)}</span></span><span class="block text-slate-400">رابط {i.name} · فقط دستگاه‌های همین شبکهٔ خصوصی؛ ورود با توکن دعوت</span></span>
          </button>
        {/each}
        {#if tsIfaces.length > 0}
          {#each tsIfaces as i (i.name + i.ip)}
            {#if String(i.ip) !== ts?.selfIp}
              <button class="flex w-full items-start gap-2.5 rounded-xl border p-2.5 text-start text-xs {bindChoice === String(i.ip) ? 'border-[#fb7185]/50 bg-[#e11d48]/12 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
                role="radio" aria-checked={bindChoice === String(i.ip)} onclick={() => (bindChoice = String(i.ip))}>
                <span class="mt-0.5">{#if bindChoice === String(i.ip)}<Check size={14} class="text-rose-300" aria-hidden="true" />{/if}</span>
                <span><span class="block font-medium">Tailscale — <span class="ltr tnum">{String(i.ip)}</span></span><span class="block text-slate-400">رابط {i.name}</span></span>
              </button>
            {/if}
          {/each}
        {/if}
        <button class="flex w-full items-start gap-2.5 rounded-xl border p-2.5 text-start text-xs {bindChoice === 'loopback' ? 'border-[#fb7185]/50 bg-[#e11d48]/12 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
          role="radio" aria-checked={bindChoice === 'loopback'} onclick={() => (bindChoice = 'loopback')}>
          <span class="mt-0.5">{#if bindChoice === 'loopback'}<Check size={14} class="text-rose-300" aria-hidden="true" />{/if}</span>
          <span><span class="block font-medium">Loopback (127.0.0.1)</span><span class="block text-slate-400">فقط برای آزمایش روی همین دستگاه؛ دستگاه دیگری نمی‌تواند وصل شود.</span></span>
        </button>
      </div>
      {#if !tsReady && ts}
        <p class="mt-2 flex items-start gap-1.5 text-[11px] leading-5 text-amber-200/90"><TriangleAlert size={13} class="mt-1 shrink-0" aria-hidden="true" /> {tsHintText}</p>
      {/if}
      {#if !tsReady && ts && (ts.state === 'not_installed' || ts.state === 'needs_login')}
        <button class="btn-soft mt-2 w-full text-xs"
          onclick={() => (ts.state === 'not_installed' ? app.openTsInstall() : app.startTsLogin())}>
          {#if ts.state === 'not_installed'}
            <Download size={14} aria-hidden="true" /> نصب Tailscale از داخل برنامه
          {:else}
            <LogIn size={14} aria-hidden="true" /> ورود به حساب Tailscale
          {/if}
        </button>
      {/if}
    </div>

    <div class="grid grid-cols-2 gap-3">
      <div>
        <label class="label" for="hs-port">پورت سرور (TCP)</label>
        <input id="hs-port" class="input ltr tnum" dir="ltr" type="number" min="1024" max="65535" bind:value={hostPort} />
      </div>
      <div class="flex items-end">
        <button class="btn-soft min-h-11 w-full !justify-start text-xs" role="switch" aria-checked={hostAuto} onclick={() => (hostAuto = !hostAuto)}>
          <span class="grid h-5 w-9 place-items-center rounded-full {hostAuto ? 'bg-[#e11d48]' : 'bg-white/15'} transition-colors">
            <span class="h-4 w-4 rounded-full bg-white transition-transform {hostAuto ? '-translate-x-2' : 'translate-x-0'}"></span>
          </span>
          تأیید خودکار مهمان‌ها
        </button>
      </div>
    </div>

    <div>
      <p class="label">حالت کنترل پیش‌فرض</p>
      <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="حالت کنترل">
        {#each modes as m2}
          <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] {hostMode === m2.v ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
            role="radio" aria-checked={hostMode === m2.v} onclick={() => (hostMode = m2.v)}>{m2.label}</button>
        {/each}
      </div>
    </div>
    <div>
      <p class="label">سیاست بافرینگ</p>
      <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="سیاست بافرینگ">
        <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] font-medium {hostBuf === 'strict' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
          role="radio" aria-checked={hostBuf === 'strict'} onclick={() => (hostBuf = 'strict')}>سخت‌گیرانه — همه هم‌زمان متوقف/ادامه</button>
        <button class="rounded-xl border px-2.5 py-2 text-start text-[11px] font-medium {hostBuf === 'independent' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
          role="radio" aria-checked={hostBuf === 'independent'} onclick={() => (hostBuf = 'independent')}>مستقل — هر دستگاه خودش جبران می‌کند</button>
      </div>
    </div>

    <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-[11px] leading-6 text-slate-400">
      <p class="flex items-center gap-1.5 text-slate-200"><ShieldCheck size={13} aria-hidden="true" /> امنیت پیش‌فرض</p>
      <p>• Bind فقط روی نشانی خصوصی/تیل‌اسکیل انتخاب‌شده — بدون Bind عمومی و بدون Funnel.</p>
      <p>• هر مهمان با دعوت‌نامهٔ یک‌بارمصرف و دارای انقضا وارد می‌شود{hostAuto ? ' (تأیید خودکار روشن است)' : ' و تا تأیید شما در انتظار می‌ماند'}.</p>
      <p>• توکن‌ها فقط در حافظه می‌مانند و هرگز در لاگ ثبت نمی‌شوند.</p>
    </div>

    <button class="btn-primary w-full text-sm" disabled={busy} onclick={submit}>
      <Radio size={16} aria-hidden="true" /> {busy ? 'در حال راه‌اندازی…' : 'شروع میزبانی'}
    </button>
  </div>
</div>

<script lang="ts">
  import { CircleCheck, Copy, ExternalLink, LoaderCircle, LogIn, TriangleAlert, X } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';

  const p = $derived(app.tsInstall);
  const open = $derived(app.tsInstallOpen);
  const phase = $derived(p?.phase ?? 'idle');
  const ts = $derived(app.net?.tailscale ?? app.snapshot?.tailscale ?? null);
  const installedNow = $derived(!!ts?.installed);
  const connectedNow = $derived(ts?.state === 'running' && !!ts?.selfIp);

  const STEPS = [
    { key: 'preparing', label: 'آماده‌سازی و بررسی سیستم' },
    { key: 'metadata', label: 'دریافت و تأیید امضای فهرست مخزن' },
    { key: 'downloading', label: 'دانلود بستهٔ Tailscale' },
    { key: 'verifying', label: 'تأیید سلامت بسته (SHA-256)' },
    { key: 'installing', label: 'نصب بسته با تأیید مدیر سیستم' },
    { key: 'configuring', label: 'فعال‌سازی سرویس tailscaled' },
  ] as const;
  const ORDER: Record<string, number> = { preparing: 0, metadata: 1, downloading: 2, verifying: 3, installing: 4, configuring: 5 };
  const curIdx = $derived(phase in ORDER ? ORDER[phase] : -1);
  const inInstallFlow = $derived(phase in ORDER);
  const dl = $derived(Math.max(0, Math.min(100, p?.downloadPercent ?? 0)));
  const inst = $derived(Math.max(0, Math.min(100, p?.installPercent ?? 0)));
  const mb = (b: number) => (b / 1_048_576).toFixed(1);

  function stepState(i: number): 'done' | 'active' | 'pending' {
    if (curIdx < 0) return 'pending';
    if (i < curIdx) return 'done';
    if (i === curIdx) return 'active';
    return 'pending';
  }
  const steps = $derived(STEPS.map((s, i) => ({ key: s.key, label: s.label, state: stepState(i) })));
  function sourceLabel(s: string | null | undefined): string {
    if (s === 'official') return 'مخزن رسمی Tailscale (pkgs.tailscale.com)';
    if (s === 'mirror') return 'آینهٔ USTC از همان مخزن رسمی Tailscale — امضا تأیید شد';
    if (s === 'custom') return 'مخزن سفارشی — امضا با کلید رسمی Tailscale تأیید شد';
    return '';
  }
</script>

{#if open}
  <div class="anim-fade fixed inset-0 z-[60] flex items-center justify-center bg-black/80 p-4 backdrop-blur-sm" role="dialog" aria-modal="true" aria-label="نصب Tailscale" tabindex="-1"
    onclick={(e) => { if (e.target === e.currentTarget) app.closeTsInstall(); }}
    onkeydown={(e) => { if (e.key === 'Escape') app.closeTsInstall(); }}>
    <div class="anim-pop flex max-h-[90vh] w-full max-w-lg flex-col overflow-hidden rounded-3xl border border-white/10 bg-[#0e0e11] shadow-2xl shadow-black/70">
      <div class="flex items-start justify-between gap-3 border-b border-white/8 px-5 py-4">
        <div>
          <h2 class="text-base font-semibold text-white">نصب Tailscale از داخل برنامه</h2>
          <p class="mt-1 text-[11px] leading-5 text-slate-400">دانلود از مخزن امضاشدهٔ Tailscale، تأیید امضا، و نصب با اجازهٔ مدیر سیستم — همراه با نمایش درصد پیشرفت.</p>
        </div>
        <button class="icon-btn !h-8 !w-8 !rounded-lg" aria-label="بستن" disabled={!!p?.active} onclick={() => app.closeTsInstall()}>
          <X size={16} aria-hidden="true" />
        </button>
      </div>

      <div class="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        {#if !p}
          <p class="flex items-center gap-2 text-sm text-slate-400"><LoaderCircle size={16} class="anim-spin" aria-hidden="true" /> در حال خواندن وضعیت…</p>
        {:else if phase === 'idle' || phase === 'preparing'}
          {#if connectedNow}
            <div class="rounded-xl border border-emerald-400/25 bg-emerald-950/40 p-4 text-sm text-emerald-100">
              <p class="flex items-center gap-2 font-medium"><CircleCheck size={16} aria-hidden="true" /> Tailscale نصب و متصل است <span class="ltr tnum text-xs font-normal text-emerald-200/80">{ts?.selfIp}</span></p>
              <p class="mt-1 text-xs leading-5 text-emerald-100/70">برای شروع میزبانی کافی است در «هم‌تماشا → میزبانی نشست» گزینهٔ «خودکار» یا «Tailscale» را انتخاب کنید.</p>
            </div>
            <button class="btn-soft mt-4 w-full text-sm" onclick={() => app.closeTsInstall()}>بستن</button>
          {:else if installedNow}
            <div class="rounded-xl border border-white/10 bg-white/[0.03] p-4 text-sm text-slate-200">
              <p class="font-medium">Tailscale روی این سیستم نصب است ولی وارد حساب نشده یا سرویسش فعال نیست.</p>
              <p class="mt-1 text-xs leading-5 text-slate-400">
                {#if ts?.state === 'not_running'}
                  سرویس tailscaled در حال اجرا نیست؛ آن را روشن کنید (مثلاً <span class="ltr">sudo systemctl start tailscaled</span>).
                {:else}
                  برای اتصال، دکمهٔ زیر را بزنید تا لینک ورود Tailscale ساخته و در همین پنجره نمایش داده شود.
                {/if}
              </p>
            </div>
            {#if ts?.state === 'needs_login'}
              <button class="btn-primary mt-4 w-full text-sm" onclick={() => app.startTsLogin()}><LogIn size={16} aria-hidden="true" /> ورود به حساب Tailscale</button>
            {/if}
            <button class="btn-soft mt-2 w-full text-sm" onclick={() => app.closeTsInstall()}>بستن</button>
          {:else}
            <p class="text-sm leading-6 text-slate-300">Tailscale روی این سیستم نصب نیست. با زدن دکمهٔ زیر، بستهٔ رسمی Tailscale از مخزن امضاشده دریافت می‌شود، امضای آن با کلید رسمی Tailscale و SHA-256 بررسی می‌شود و سپس با اجازهٔ مدیر سیستم نصب و سرویس <span class="ltr">tailscaled</span> فعال می‌شود.</p>
            <ul class="mt-3 space-y-1.5 text-xs leading-5 text-slate-400">
              <li>• ابتدا مخزن رسمی <span class="ltr">pkgs.tailscale.com</span> امتحان می‌شود و اگر در دسترس نبود، آینهٔ USTC همان مخزن (با همان امضای Tailscale).</li>
              <li>• در پایان نصب، سیستم‌عامل پنجرهٔ احراز هویت مدیر را نشان می‌دهد؛ رمز مدیر را همان‌جا وارد کنید.</li>
              <li>• پس از نصب می‌توانید همین‌جا با حساب Tailscale وارد شوید.</li>
            </ul>
            {#if phase === 'preparing'}
              <p class="mt-4 flex items-center gap-2 text-xs text-slate-400"><LoaderCircle size={14} class="anim-spin" aria-hidden="true" /> {p.detail || 'در حال آماده‌سازی…'}</p>
            {:else}
              <button class="btn-primary mt-4 w-full text-sm" onclick={() => app.startTsInstall()}>شروع نصب Tailscale</button>
            {/if}
            <p class="mt-2 text-center text-[11px] text-slate-500">فقط روی Ubuntu/Debian (apt) پشتیبانی می‌شود.</p>
          {/if}
        {:else if inInstallFlow}
          <ol class="space-y-2">
            {#each steps as s (s.key)}
              <li class="flex items-center gap-2.5 text-[12.5px] {s.state === 'pending' ? 'text-slate-500' : s.state === 'active' ? 'font-medium text-white' : 'text-slate-300'}">
                {#if s.state === 'done'}
                  <CircleCheck size={16} class="shrink-0 text-emerald-300" aria-hidden="true" />
                {:else if s.state === 'active'}
                  <LoaderCircle size={16} class="anim-spin shrink-0 text-rose-300" aria-hidden="true" />
                {:else}
                  <span class="h-4 w-4 shrink-0 rounded-full border border-white/15" aria-hidden="true"></span>
                {/if}
                <span>{s.label}</span>
              </li>
            {/each}
          </ol>

          <div class="mt-4 space-y-3 rounded-xl border border-white/8 bg-white/[0.03] p-3.5">
            <div>
              <div class="mb-1.5 flex items-center justify-between text-[11.5px]">
                <span class="text-slate-300">درصد دانلود بسته</span>
                <span class="ltr tnum font-semibold text-rose-200">{Math.floor(dl)}%</span>
              </div>
              <div class="h-2 w-full overflow-hidden rounded-full bg-white/8" role="progressbar" aria-label="درصد دانلود بستهٔ Tailscale" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(dl)}>
                <div class="h-full rounded-full bg-gradient-to-l from-rose-500 to-amber-400 transition-[width] duration-200" style="width: {dl}%"></div>
              </div>
              {#if p.totalBytes > 0}
                <p class="mt-1 text-[11px] text-slate-500"><span class="ltr tnum">{mb(p.downloadedBytes)}</span> از <span class="ltr tnum">{mb(p.totalBytes)}</span> مگابایت</p>
              {/if}
            </div>
            <div>
              <div class="mb-1.5 flex items-center justify-between text-[11.5px]">
                <span class="text-slate-300">درصد نصب بسته</span>
                <span class="ltr tnum font-semibold text-amber-200">{Math.floor(inst)}%</span>
              </div>
              <div class="h-2 w-full overflow-hidden rounded-full bg-white/8" role="progressbar" aria-label="درصد نصب بستهٔ Tailscale" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(inst)}>
                <div class="h-full rounded-full bg-gradient-to-l from-amber-400 to-emerald-400 transition-[width] duration-200" style="width: {inst}%"></div>
              </div>
            </div>
          </div>

          <p class="mt-3 flex items-start gap-2 text-xs leading-5 text-slate-300" role="status" aria-live="polite">
            <LoaderCircle size={14} class="anim-spin mt-1 shrink-0 text-rose-300" aria-hidden="true" />
            <span>{p.detail || 'در حال انجام…'}</span>
          </p>
          <p class="mt-2 text-[11px] leading-5 text-slate-500">
            {#if p.version}نسخهٔ هدف: <span class="ltr tnum">{p.version}</span> · {/if}
            {#if p.source}{sourceLabel(p.source)}{/if}
          </p>
        {:else if phase === 'done'}
          {#if connectedNow}
            <div class="rounded-xl border border-emerald-400/25 bg-emerald-950/40 p-4 text-sm text-emerald-100">
              <p class="flex items-center gap-2 font-medium"><CircleCheck size={16} aria-hidden="true" /> Tailscale نصب و متصل است <span class="ltr tnum text-xs font-normal text-emerald-200/80">{ts?.selfIp}</span></p>
            </div>
            <button class="btn-soft mt-4 w-full text-sm" onclick={() => app.closeTsInstall()}>بستن</button>
          {:else}
            <div class="rounded-xl border border-emerald-400/25 bg-emerald-950/40 p-4 text-sm text-emerald-100">
              <p class="flex items-center gap-2 font-medium"><CircleCheck size={16} aria-hidden="true" /> نصب Tailscale کامل شد</p>
              <p class="mt-1.5 text-xs leading-5 text-emerald-100/80">{p.detail}</p>
            </div>
            <div class="mt-4 grid gap-2">
              <button class="btn-primary w-full text-sm" onclick={() => app.startTsLogin()}><LogIn size={16} aria-hidden="true" /> ورود به حساب Tailscale</button>
              <button class="btn-soft w-full text-sm" onclick={() => app.closeTsInstall()}>بعداً (بستن)</button>
            </div>
            <p class="mt-2 text-center text-[11px] text-slate-500">اگر نمی‌خواهید الان وارد شوید، بعداً از دکمهٔ «ورود به Tailscale» استفاده کنید.</p>
          {/if}
        {:else if phase === 'login'}
          <div class="rounded-xl border border-white/10 bg-white/[0.03] p-4">
            <p class="flex items-center gap-2 text-sm font-medium text-white"><LogIn size={16} class="text-rose-300" aria-hidden="true" /> ورود به حساب Tailscale</p>
            {#if p.loginUrl}
              <p class="mt-1.5 text-xs leading-5 text-slate-400">لینک ورود آماده است. آن را در مرورگر باز کنید و وارد حساب Tailscale شوید؛ به‌محض تأیید دستگاه، این پنجره خودکار به «متصل شد» تغییر می‌کند.</p>
              <p class="ltr mt-2.5 break-all rounded-lg bg-black/45 px-2.5 py-2 text-[11.5px] text-rose-200">{p.loginUrl}</p>
              <div class="mt-3 flex flex-wrap gap-2">
                <button class="btn-primary min-h-9 text-xs" onclick={() => app.openTsLoginUrl()}><ExternalLink size={14} aria-hidden="true" /> باز کردن در مرورگر</button>
                <button class="btn-soft min-h-9 text-xs" onclick={() => app.copy(p.loginUrl ?? '', 'لینک ورود کپی شد.')}><Copy size={14} aria-hidden="true" /> کپی لینک</button>
              </div>
            {:else}
              <p class="mt-1.5 text-xs leading-5 text-slate-400">در حال اجرای <span class="ltr">tailscale up</span> برای ساختن لینک ورود…</p>
            {/if}
          </div>
          <p class="mt-3 flex items-center gap-2 text-xs text-slate-300" role="status" aria-live="polite">
            <LoaderCircle size={14} class="anim-spin text-rose-300" aria-hidden="true" /> {p.detail || 'در انتظار ورود در مرورگر…'}
          </p>
          <button class="btn-soft mt-3 w-full text-xs" onclick={() => app.cancelTsLogin()}><X size={14} aria-hidden="true" /> انصراف از ورود</button>
        {:else if phase === 'connected'}
          <div class="rounded-xl border border-emerald-400/25 bg-emerald-950/40 p-4 text-sm text-emerald-100">
            <p class="flex items-center gap-2 font-medium"><CircleCheck size={16} aria-hidden="true" /> Tailscale متصل شد</p>
            <p class="mt-1.5 text-xs text-emerald-100/80">{p.detail}</p>
            {#if ts?.selfDnsName}<p class="ltr tnum mt-1 text-[11px] text-emerald-100/70">{ts.selfDnsName}</p>{/if}
          </div>
          <button class="btn-soft mt-4 w-full text-sm" onclick={() => app.closeTsInstall()}>بستن</button>
        {:else if phase === 'error'}
          <div class="rounded-xl border border-rose-400/30 bg-rose-950/50 p-4 text-sm text-rose-100" role="alert">
            <p class="flex items-center gap-2 font-medium"><TriangleAlert size={16} aria-hidden="true" /> {p.detail || 'عملیات ناموفق بود'}</p>
            {#if p.error}<p class="mt-2 whitespace-pre-line break-words text-xs leading-6 text-rose-100/85">{p.error}</p>{/if}
          </div>
          <div class="mt-4 grid gap-2">
            {#if installedNow}
              <button class="btn-primary w-full text-sm" onclick={() => app.startTsLogin()}><LogIn size={16} aria-hidden="true" /> تلاش دوباره برای ورود</button>
            {:else}
              <button class="btn-primary w-full text-sm" onclick={() => app.startTsInstall()}>تلاش دوباره برای نصب</button>
            {/if}
            <button class="btn-soft w-full text-sm" onclick={() => app.closeTsInstall()}>بستن</button>
          </div>
        {/if}
      </div>
    </div>
  </div>
{/if}

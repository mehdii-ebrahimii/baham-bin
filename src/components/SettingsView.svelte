<script lang="ts">
  import { onMount } from 'svelte';
  import { ArrowRight, Settings as SettingsIcon, MonitorPlay, Sparkles, Radio, SlidersHorizontal, ShieldCheck, Cpu, RotateCcw, Copy, Check } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import type { Preferences, ControlMode, BufferingPolicy } from '../lib/types';
  import { copyText } from '../lib/api';

  onMount(() => { void app.refreshNetwork(); });

  const snap = $derived(app.snapshot!);
  const prefs = $derived(snap.prefs);
  let nameDraft = $state('');
  let nameSaved = $state(false);
  $effect(() => { nameDraft = snap.deviceName; });

  function set(patch: Partial<Preferences>) { void app.savePrefs(patch); }
  function num(e: Event): number { return Number((e.currentTarget as HTMLInputElement).value); }

  async function saveName() {
    const n = nameDraft.trim();
    if (!n) return;
    await app.setDeviceName(n);
    nameSaved = true;
    setTimeout(() => (nameSaved = false), 1800);
  }
  function resetDefaults() {
    const p: Preferences = {
      volume: 80, muted: false, rate: 1, hwdec: true, audioTrack: null, subtitleTrack: null, subtitlesEnabled: true,
      subFont: 'Vazirmatn', subSize: 46, subColor: '#FFFFFF', subBorder: 2, subDelayMs: 0, audioDelayMs: 0, aspect: null, zoom: 'fit',
      countdownSound: true, countdownDurationMs: 3000, manualLeadMs: 25000, manualSound: true, ambientMode: false,
      resumePlayback: true, autoNext: true, cinematic: true, controlMode: 'shared', bufferingPolicy: 'strict', autoApproveGuests: false,
      port: 47821, networkCountdownMs: 3000, deadbandMs: 100, softMaxMs: 700, hardResyncMs: 1200, maxRateCorrection: 0.03, manualOffsetMs: 0, autoHash: true,
    };
    void app.savePrefs(p);
    app.notify('success', 'تنظیمات به مقادیر پیش‌فرض بازگشت.');
  }
  const ts = $derived(app.net?.tailscale ?? snap.tailscale);
  const modes: { v: ControlMode; label: string }[] = [
    { v: 'host_only', label: 'فقط میزبان' }, { v: 'shared', label: 'کنترل مشترک' }, { v: 'request_control', label: 'با درخواست کنترل' }, { v: 'guest_view_only', label: 'فقط تماشا' },
  ];
</script>

{#snippet toggle(label: string, desc: string, key: keyof Preferences)}
  <button class="flex w-full items-start justify-between gap-4 py-3 text-start" role="switch" aria-checked={Boolean(prefs[key])} onclick={() => set({ [key]: !prefs[key] } as Partial<Preferences>)}>
    <span class="min-w-0">
      <span class="block text-sm text-slate-100">{label}</span>
      <span class="block text-xs leading-5 text-slate-400">{desc}</span>
    </span>
    <span class="mt-1 grid h-6 w-11 shrink-0 place-items-center rounded-full px-0.5 transition-colors {prefs[key] ? 'bg-[#e11d48]' : 'bg-white/12'}">
      <span class="h-5 w-5 rounded-full bg-white shadow transition-transform {prefs[key] ? '-translate-x-[10px]' : 'translate-x-[10px]'}"></span>
    </span>
  </button>
{/snippet}

<div class="h-full overflow-y-auto">
  <div class="mx-auto max-w-4xl px-5 pb-16 pt-5 sm:px-8">
    <header class="mb-6 flex items-center justify-between gap-3">
      <div class="flex items-center gap-3">
        <button class="icon-btn" aria-label="بازگشت" onclick={() => app.setView(app.mediaLoaded ? 'player' : 'home')}><ArrowRight size={19} aria-hidden="true" /></button>
        <div>
          <h1 class="flex items-center gap-2 text-lg font-bold text-white"><SettingsIcon size={19} class="text-rose-300" aria-hidden="true" /> تنظیمات</h1>
          <p class="text-xs text-slate-400">تنظیمات پخش و صدا فقط برای همین دستگاه است و هرگز با هم‌تماشا به اشتراک گذاشته نمی‌شود. تغییرات بلافاصله ذخیره می‌شوند.</p>
        </div>
      </div>
      <button class="btn-ghost min-h-10 text-xs" onclick={resetDefaults}><RotateCcw size={15} aria-hidden="true" /> بازنشانی پیش‌فرض‌ها</button>
    </header>

    <div class="space-y-5">
      <!-- Playback & picture -->
      <section class="card p-5">
        <h2 class="section-title"><MonitorPlay size={16} class="text-rose-300" aria-hidden="true" /> پخش و تصویر</h2>
        <div class="divide-y divide-white/6">
          {@render toggle('ادامهٔ پخش از آخرین موقعیت', 'هنگام باز کردن دوبارهٔ یک فیلم، از همان‌جا که رها کرده‌اید ادامه دهید (در حالت تنها و هم‌ترازی دستی).', 'resumePlayback')}
          {@render toggle('پخش خودکار فیلم بعدی', 'در پایان فیلم، آیتم بعدی پلی‌لیست به‌صورت خودکار پخش شود.', 'autoNext')}
          {@render toggle('حالت سینمایی (مخفی‌شدن خودکار کنترل‌ها)', 'وقتی در حال پخش هستید و پنلی باز نیست، نوار کنترل پس از چند ثانیه مخفی می‌شود و با حرکت ماوس، لمس یا کلید دوباره ظاهر می‌شود.', 'cinematic')}
          {@render toggle('رمزگشایی سخت‌افزاری', 'استفاده از GPU (مثلاً VA-API / NVDEC / VideoToolbox). در صورت خطا، پخش‌کننده به‌صورت خودکار به رمزگشایی نرم‌افزاری برمی‌گردد و به شما اطلاع می‌دهد. تغییر بلافاصله روی پخش فعلی اعمال می‌شود.', 'hwdec')}
          {@render toggle('نور محیطی (Ambient)', 'رنگ میانگین کادر ویدیو به‌صورت کم‌مصرف (حدود هر ۳.۵ ثانیه) نمونه‌برداری و به‌عنوان هالهٔ ملایم پشت کنترل‌ها نمایش داده می‌شود. برای کاهش مصرف پردازنده خاموش بماند.', 'ambientMode')}
        </div>
        {#if ts.state !== 'running'}
          <p class="mt-3 rounded-xl bg-white/[0.03] p-2.5 text-[11px] leading-5 text-slate-400">Tailscale: {app.net?.hint ?? 'Tailscale در دسترس نیست'}</p>
        {/if}
        {#if snap.engine.libraryPath}
          <p class="mt-2 text-[11px] text-slate-500">کتابخانهٔ libmpv: <span class="ltr">{snap.engine.libraryPath}</span></p>
        {/if}
      </section>

      <!-- Subtitles look -->
      <section class="card p-5">
        <h2 class="section-title"><Sparkles size={16} class="text-rose-300" aria-hidden="true" /> نمایش زیرنویس</h2>
        <div class="grid gap-4 sm:grid-cols-2">
          <div>
            <label class="label" for="st-font">قلم زیرنویس</label>
            <input id="st-font" class="input" maxlength="60" value={prefs.subFont} onchange={(e) => set({ subFont: (e.currentTarget as HTMLInputElement).value.trim() || 'Vazirmatn' })} />
          </div>
          <div>
            <label class="label" for="st-color">رنگ زیرنویس</label>
            <div class="flex items-center gap-2">
              <input id="st-color" type="color" class="h-11 w-14 cursor-pointer rounded-xl border border-white/10 bg-transparent" value={prefs.subColor} onchange={(e) => set({ subColor: (e.currentTarget as HTMLInputElement).value.toUpperCase() })} />
              <span class="ltr tnum text-xs text-slate-400">{prefs.subColor}</span>
            </div>
          </div>
          <div>
            <label class="label" for="st-size">اندازهٔ قلم: <span class="ltr tnum">{prefs.subSize}</span></label>
            <input id="st-size" class="rng w-full" type="range" min="16" max="120" step="2" value={prefs.subSize} onchange={(e) => set({ subSize: num(e) })} />
          </div>
          <div>
            <label class="label" for="st-border">ضخامت حاشیه: <span class="ltr tnum">{prefs.subBorder}</span></label>
            <input id="st-border" class="rng w-full" type="range" min="0" max="10" step="1" value={prefs.subBorder} onchange={(e) => set({ subBorder: num(e) })} />
          </div>
        </div>
        <p class="mt-2 text-[11px] leading-5 text-slate-500">قالب‌های SRT، ASS/SSA و WebVTT پشتیبانی می‌شوند؛ زیرنویس‌های خارجی هم‌نام کنار فایل فیلم به‌صورت خودکار شناسایی می‌شوند. تأخیر صدا/زیرنویس و ترک‌ها از دکمه‌های نوار کنترل تنظیم می‌شوند.</p>
      </section>

      <!-- Experience -->
      <section class="card p-5">
        <h2 class="section-title"><Sparkles size={16} class="text-rose-300" aria-hidden="true" /> تجربهٔ تماشا</h2>
        <div class="grid gap-4 sm:grid-cols-2">
          <div>
            <label class="label" for="st-cd">مدت شمارش معکوس پیش از اجرای هم‌زمان: <span class="ltr tnum">{Math.round(prefs.networkCountdownMs / 1000)} ثانیه</span></label>
            <input id="st-cd" class="rng w-full" type="range" min="0" max="10" step="1" value={prefs.networkCountdownMs / 1000} onchange={(e) => set({ networkCountdownMs: num(e) * 1000 })} />
            <p class="mt-1 text-[11px] leading-5 text-slate-500">پس از آماده‌شدن همهٔ دستگاه‌ها (سد آمادگی)، شمارش معکوس نمایش داده و سپس دستور در زمان مشترک اجرا می‌شود. شمارش معکوس در خود ویدیو هم با OSD نمایش داده می‌شود.</p>
          </div>
          <div>
            <label class="label" for="st-lead">پیش‌فرض شروع کارت سینک دستی: <span class="ltr tnum">{Math.round(prefs.manualLeadMs / 1000)} ثانیه بعد</span></label>
            <input id="st-lead" class="rng w-full" type="range" min="5" max="120" step="5" value={prefs.manualLeadMs / 1000} onchange={(e) => set({ manualLeadMs: num(e) * 1000 })} />
            <p class="mt-1 text-[11px] leading-5 text-slate-500">هنگام ساخت کارت سینک، این مدت به زمان فعلی اضافه می‌شود تا فرصت فرستادن کارت و باز کردن فیلم روی دستگاه مقابل باشد.</p>
          </div>
        </div>
        <div class="mt-3 divide-y divide-white/6">
          {@render toggle('صدای شمارش معکوس نشست شبکه‌ای', 'پیش از اجرای هم‌زمان دستور زمان‌بندی‌شده، چند بوق کوتاه پخش شود.', 'countdownSound')}
          {@render toggle('صدای شمارش معکوس و شروع کارت سینک دستی', 'در ثانیه‌های آخر پیش از شروع قرارداد آفلاین و لحظهٔ شروع، صدای کوتاه پخش شود.', 'manualSound')}
        </div>
      </section>

      <!-- Session defaults -->
      <section class="card p-5">
        <h2 class="section-title"><Radio size={16} class="text-rose-300" aria-hidden="true" /> پیش‌فرض‌های نشست شبکه‌ای</h2>
        <div class="grid gap-4 sm:grid-cols-2">
          <div>
            <p class="label">حالت کنترل پیش‌فرض هنگام میزبانی</p>
            <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="حالت کنترل پیش‌فرض">
              {#each modes as m}
                <button class="rounded-xl border px-2.5 py-2 text-xs {prefs.controlMode === m.v ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
                  role="radio" aria-checked={prefs.controlMode === m.v} onclick={() => set({ controlMode: m.v })}>{m.label}</button>
              {/each}
            </div>
          </div>
          <div>
            <p class="label">سیاست بافرینگ پیش‌فرض</p>
            <div class="grid grid-cols-2 gap-1.5" role="radiogroup" aria-label="سیاست بافرینگ پیش‌فرض">
              <button class="rounded-xl border px-2.5 py-2 text-xs font-medium {prefs.bufferingPolicy === 'strict' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
                role="radio" aria-checked={prefs.bufferingPolicy === 'strict'} onclick={() => set({ bufferingPolicy: 'strict' as BufferingPolicy })}>سخت‌گیرانه (Strict)</button>
              <button class="rounded-xl border px-2.5 py-2 text-xs font-medium {prefs.bufferingPolicy === 'independent' ? 'border-[#fb7185]/50 bg-[#e11d48]/15 text-white' : 'border-white/8 bg-white/[0.03] text-slate-300 hover:bg-white/[0.06]'}"
                role="radio" aria-checked={prefs.bufferingPolicy === 'independent'} onclick={() => set({ bufferingPolicy: 'independent' as BufferingPolicy })}>مستقل (Independent)</button>
            </div>
          </div>
          <div>
            <label class="label" for="st-port">پورت پیش‌فرض سرور میزبان (TCP)</label>
            <input id="st-port" class="input ltr tnum" dir="ltr" type="number" min="1024" max="65535" value={prefs.port} onchange={(e) => set({ port: Math.round(num(e)) })} />
          </div>
          <div class="flex items-end pb-1">
            <p class="text-[11px] leading-5 text-slate-500">سرور فقط روی نشانی خصوصی انتخاب‌شده (Tailscale / LAN) Bind می‌شود و در حالت عادی هرگز روی همهٔ رابط‌ها یا 0.0.0.0 باز نمی‌شود. حالت «فقط میزبان» و «فقط تماشا» امن‌ترین گزینه‌ها هستند.</p>
          </div>
        </div>
        <div class="mt-2 divide-y divide-white/6">
          {@render toggle('تأیید خودکار مهمان‌های دارای دعوت‌نامهٔ معتبر', 'خاموش (پیش‌فرض): هر مهمان جدید در پنل هم‌تماشا تا تأیید دستی شما در انتظار می‌ماند. روشن: دعوت‌نامهٔ معتبر بدون تأیید وارد می‌شود.', 'autoApproveGuests')}
        </div>
      </section>

      <!-- Advanced sync -->
      <section class="card p-5">
        <h2 class="section-title"><SlidersHorizontal size={16} class="text-rose-300" aria-hidden="true" /> تنظیمات پیشرفتهٔ هم‌گام‌سازی</h2>
        <div class="grid gap-4 sm:grid-cols-2">
          <div>
            <label class="label" for="st-dead"><span class="ltr tnum">{prefs.deadbandMs}</span> میلی‌ثانیه — محدودهٔ مرده (بدون اصلاح تا وقتی |رانش| کمتر از این باشد)</label>
            <input id="st-dead" class="rng w-full" type="range" min="30" max="400" step="10" value={prefs.deadbandMs} onchange={(e) => set({ deadbandMs: num(e) })} />
          </div>
          <div>
            <label class="label" for="st-soft"><span class="ltr tnum">{prefs.softMaxMs}</span> میلی‌ثانیه — سقف ناحیهٔ اصلاح نرم (بیش از آن: جبران سخت)</label>
            <input id="st-soft" class="rng w-full" type="range" min="200" max="2000" step="50" value={prefs.softMaxMs} onchange={(e) => set({ softMaxMs: num(e) })} />
          </div>
          <div>
            <label class="label" for="st-hard"><span class="ltr tnum">{prefs.hardResyncMs}</span> میلی‌ثانیه — آستانهٔ جبران سخت (Hard Resync با هیسترزیس و زمان انتظار)</label>
            <input id="st-hard" class="rng w-full" type="range" min="500" max="5000" step="100" value={prefs.hardResyncMs} onchange={(e) => set({ hardResyncMs: num(e) })} />
          </div>
          <div>
            <label class="label" for="st-rate">حداکثر اصلاح سرعت نرم: <span class="ltr tnum">±{(prefs.maxRateCorrection * 100).toFixed(1)}٪</span> (مستقل از سرعت کاربر)</label>
            <input id="st-rate" class="rng w-full" type="range" min="0" max="0.08" step="0.005" value={prefs.maxRateCorrection} onchange={(e) => set({ maxRateCorrection: num(e) })} />
          </div>
          <div>
            <label class="label" for="st-moff">آفست دستی قرارداد آفلاین (میلی‌ثانیه؛ مثبت = پخش دیرتر از خط زمانی قرارداد)</label>
            <input id="st-moff" class="input ltr tnum" dir="ltr" type="number" min="-600000" max="600000" step="100" value={prefs.manualOffsetMs} onchange={(e) => set({ manualOffsetMs: num(e) })} />
          </div>
          <div class="flex items-end">
            <p class="text-[11px] leading-5 text-slate-500">پیش‌فرض‌ها بر اساس سند طراحی: مرده ۱۰۰، نرم ۱۰۰ تا ۷۰۰، حداکثر ۳٪، جبران سخت ۷۰۰ تا ۱۵۰۰ میلی‌ثانیه. اصلاح نرم/سخت هنگام بافرینگ، پیمایش و توقف غیرفعال است.</p>
          </div>
        </div>
        <div class="mt-2 divide-y divide-white/6">
          {@render toggle('محاسبهٔ هش کامل BLAKE3 در پس‌زمینه', 'برای فایل‌های محلی، پس از بارگذاری و بدون کند کردن پخش، هش کامل در پس‌زمینه محاسبه می‌شود تا تطبیق با فایل دستگاه مقابل «دقیق» باشد. فقط مقدار هش (نه فایل یا مسیر) در نشست به اشتراک گذاشته می‌شود.', 'autoHash')}
        </div>
      </section>

      <!-- Device & about -->
      <section class="card p-5">
        <h2 class="section-title"><ShieldCheck size={16} class="text-rose-300" aria-hidden="true" /> دستگاه و حریم خصوصی</h2>
        <div class="grid gap-4 sm:grid-cols-2">
          <div>
            <label class="label" for="st-name">نام دستگاه (در نشست‌ها نمایش داده می‌شود)</label>
            <div class="flex gap-2">
              <input id="st-name" class="input" maxlength="64" bind:value={nameDraft} onkeydown={(e) => { if (e.key === 'Enter') void saveName(); }} />
              <button class="btn-soft shrink-0 text-xs" onclick={saveName}>{#if nameSaved}<Check size={15} aria-hidden="true" />{:else}ذخیره{/if}</button>
            </div>
            {#if app.mode === 'host' || app.mode === 'guest'}
              <p class="mt-1 text-[11px] text-amber-200/90">در حین نشست فعال، نام دستگاه قابل تغییر نیست.</p>
            {/if}
          </div>
          <div>
            <p class="label">شناسهٔ تصادفی این دستگاه (فقط محلی)</p>
            <div class="flex items-center gap-2">
              <span class="ltr tnum flex-1 truncate rounded-xl border border-white/10 bg-black/40 px-3 py-2.5 font-mono text-[11px] text-slate-300">{snap.deviceId}</span>
              <button class="icon-btn !h-11 !w-11 border border-white/10" aria-label="کپی شناسهٔ دستگاه" onclick={() => app.copy(snap.deviceId, 'شناسهٔ دستگاه کپی شد.')}><Copy size={15} aria-hidden="true" /></button>
            </div>
          </div>
        </div>
        <ul class="mt-4 space-y-1.5 text-[11px] leading-6 text-slate-400">
          <li>• ویدیو یا فایل‌های شما هرگز از طریق شبکه فرستاده نمی‌شوند و پروتکل هم‌گام‌سازی هیچ راهی برای خواندن یا اجرای فایل‌های دستگاه مقابل ندارد.</li>
          <li>• توکن‌های نشست فقط در حافظه‌اند، در لاگ ثبت نمی‌شوند و با پایان نشست/حذف مهمان باطل می‌شوند.</li>
          <li>• هیچ تحلیل‌گر، تلمتری یا سرور بیرونی وجود ندارد؛ تاریخچه، پلی‌لیست و تنظیمات در پایگاه‌دادهٔ محلی SQLite روی همین دستگاه ذخیره می‌شوند.</li>
          <li>• Tailscale فقط از طریق CLI نصب‌شده و فقط‌خواندنی استفاده می‌شود؛ رمز یا کلید API ذخیره نمی‌شود و تنظیمات tailnet تغییر نمی‌کند.</li>
        </ul>
        <div class="mt-4 flex flex-wrap items-center gap-2 border-t border-white/8 pt-4 text-[11px] text-slate-500">
          <Cpu size={13} aria-hidden="true" />
          <span class="ltr tnum">Baham Bin v{snap.appVersion}</span>
          <span>·</span>
          <span>موتور: libmpv (بارگذاری پویا) · رابط: Tauri 2 + Svelte 5</span>
          <button class="btn-ghost ms-auto min-h-9 !px-3 text-xs" onclick={() => app.openDialog('shortcuts')}>میان‌برهای صفحه‌کلید</button>
        </div>
      </section>
    </div>
  </div>
</div>

<script lang="ts">
  import { X, Captions, Check, Minus, Plus, FolderOpen, Volume2, ChevronDown, Activity, Keyboard } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatBitrate } from '../lib/format';
  import type { TrackInfo } from '../lib/types';

  const snap = $derived(app.snapshot!);
  const status = $derived(app.status);
  const prefs = $derived(snap.prefs);
  const audioTracks = $derived(status?.tracks.filter((t) => t.kind === 'audio') ?? []);
  const subTracks = $derived(status?.tracks.filter((t) => t.kind === 'sub') ?? []);
  const rates = [0.5, 0.75, 1, 1.25, 1.5, 2];
  const aspects: { v: string | null; label: string }[] = [
    { v: null, label: 'خودکار' }, { v: '16:9', label: '16:9' }, { v: '4:3', label: '4:3' }, { v: '21:9', label: '21:9' }, { v: '2.35:1', label: '2.35:1' }, { v: '1:1', label: '1:1' },
  ];
  const zooms: { v: string; label: string }[] = [
    { v: 'fit', label: 'تناسب کامل' }, { v: 'fill', label: 'پر کردن کادر' }, { v: 'zoom', label: 'بزرگ‌نمایی' },
  ];
  let adv = $state(false);

  function trackLabel(t: TrackInfo): string {
    const name = t.title || t.codecDescription || t.codec || `آهنگ ${t.id}`;
    const extras: string[] = [];
    if (t.lang) extras.push(t.lang);
    if (t.kind === 'audio' && t.channels) extras.push(`${t.channels} کانال`);
    if (t.external) extras.push('خارجی');
    if (t.default) extras.push('پیش‌فرض');
    if (t.forced) extras.push('اجباری');
    return extras.length ? `${name} — ${extras.join(' · ')}` : name;
  }
  async function pickSub(id: number | null) {
    if (id === null) {
      await app.setSubtitlesEnabled(false);
      return;
    }
    if (!prefs.subtitlesEnabled) await app.setSubtitlesEnabled(true);
    await app.control('set_subtitle_track', id);
  }
  function close() {
    app.closeSheet();
  }
  const subOn = $derived(prefs.subtitlesEnabled);
</script>

<div class="px-4 pt-3 sm:px-6">
  <div class="anim-fade mx-auto max-w-3xl rounded-2xl border border-white/10 bg-[#101013] p-4" role="region" aria-label="منوی تنظیمات">
    <div class="mb-3 flex items-center justify-between">
      <p class="text-sm font-semibold text-white">تنظیمات</p>
      <button class="icon-btn !h-8 !w-8 !rounded-lg" aria-label="بستن تنظیمات" onclick={close}><X size={16} aria-hidden="true" /></button>
    </div>

    <div class="grid gap-4 md:grid-cols-3">
      <!-- Subtitles -->
      <section aria-label="زیرنویس">
        <div class="mb-1.5 flex items-center justify-between gap-2">
          <p class="flex items-center gap-1.5 text-xs font-medium text-slate-300"><Captions size={14} aria-hidden="true" /> زیرنویس</p>
          <button class="inline-flex items-center gap-1.5 rounded-full border border-white/10 bg-white/5 px-2 py-1 text-[11px] text-slate-200 transition-colors hover:bg-white/10"
            role="switch" aria-checked={subOn} onclick={() => app.setSubtitlesEnabled(!subOn)}>
            <span class="relative inline-block h-4 w-7 rounded-full transition-colors {subOn ? 'bg-[#e11d48]' : 'bg-white/15'}">
              <span class="absolute top-0.5 h-3 w-3 rounded-full bg-white transition-all {subOn ? 'start-3.5' : 'start-0.5'}"></span>
            </span>
            {subOn ? 'روشن' : 'خاموش'}
          </button>
        </div>
        <div class="max-h-36 space-y-0.5 overflow-y-auto pe-1" role="listbox" aria-label="فهرست زیرنویس‌ها">
          <button class="flex min-h-9 w-full items-center justify-between rounded-lg px-2.5 text-start text-[13px] {!subOn ? 'bg-white/10 text-white' : 'text-slate-300 hover:bg-white/5'}"
            role="option" aria-selected={!subOn} onclick={() => pickSub(null)}>بدون زیرنویس</button>
          {#each subTracks as t (t.id)}
            {@const selected = t.selected && subOn}
            <button class="flex min-h-9 w-full items-center justify-between gap-2 rounded-lg px-2.5 text-start text-[13px] {selected ? 'bg-[#e11d48]/15 text-rose-100' : 'text-slate-300 hover:bg-white/5'}"
              role="option" aria-selected={selected} onclick={() => pickSub(t.id)}>
              <span class="line-clamp-1">{trackLabel(t)}</span>
              {#if selected}<Check size={14} class="shrink-0 text-rose-300" aria-hidden="true" />{/if}
            </button>
          {/each}
          {#if subTracks.length === 0}
            <p class="px-2.5 py-1.5 text-[11px] leading-5 text-slate-500">زیرنویس داخلی پیدا نشد.</p>
          {/if}
        </div>
        <button class="mt-1.5 inline-flex min-h-8 items-center gap-1.5 rounded-lg px-2 text-[11px] text-slate-300 transition-colors hover:bg-white/5 hover:text-white" onclick={() => app.addSubtitleFromDialog()}>
          <FolderOpen size={13} aria-hidden="true" /> افزودن فایل زیرنویس
        </button>
      </section>

      <!-- Audio / language -->
      <section aria-label="زبان و صدای فیلم">
        <p class="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-slate-300"><Volume2 size={14} aria-hidden="true" /> زبان و صدای فیلم</p>
        <div class="max-h-40 space-y-0.5 overflow-y-auto pe-1" role="listbox" aria-label="فهرست صداها">
          {#each audioTracks as t (t.id)}
            {@const selected = t.selected}
            <button class="flex min-h-9 w-full items-center justify-between gap-2 rounded-lg px-2.5 text-start text-[13px] {selected ? 'bg-[#e11d48]/15 text-rose-100' : 'text-slate-300 hover:bg-white/5'}"
              role="option" aria-selected={selected} onclick={() => app.control('set_audio_track', t.id)}>
              <span class="line-clamp-1">{trackLabel(t)}</span>
              {#if selected}<Check size={14} class="shrink-0 text-rose-300" aria-hidden="true" />{/if}
            </button>
          {/each}
          {#if audioTracks.length === 0}
            <p class="px-2.5 py-1.5 text-[11px] text-slate-500">هنوز صدایی شناسایی نشده است.</p>
          {/if}
        </div>
      </section>

      <!-- Speed -->
      <section aria-label="سرعت پخش">
        <p class="mb-1.5 text-xs font-medium text-slate-300">سرعت پخش</p>
        <div class="flex flex-wrap gap-1.5">
          {#each rates as r}
            <button class="min-h-8 rounded-lg border px-2.5 text-xs transition-colors {Math.abs(snap.baseRate - r) < 0.001 ? 'border-transparent bg-[#e11d48] text-white' : 'border-white/10 bg-white/5 text-slate-200 hover:bg-white/10'}"
              aria-pressed={Math.abs(snap.baseRate - r) < 0.001} onclick={() => app.setRate(r)}>
              <span class="ltr tnum">{r}×</span>
            </button>
          {/each}
        </div>
      </section>
    </div>

    <!-- Advanced -->
    <div class="mt-3 border-t border-white/8 pt-1">
      <button type="button" class="flex w-full items-center justify-between gap-2 rounded-lg px-1 py-2 text-xs font-medium text-slate-300 transition-colors hover:text-white"
        aria-expanded={adv} aria-controls="settings-advanced" onclick={() => (adv = !adv)}>
        <span>تنظیمات پیشرفته</span>
        <ChevronDown size={15} class={adv ? 'rotate-180 transition-transform' : 'transition-transform'} aria-hidden="true" />
      </button>
      {#if adv}
        <div id="settings-advanced" class="anim-fade grid gap-4 pt-2 md:grid-cols-2">
          <div class="space-y-3 rounded-xl border border-white/8 bg-white/[0.02] p-3">
            <p class="text-[11px] font-medium text-slate-300">زیرنویس — تنظیم دقیق</p>
            <div>
              <p class="label !mb-1 !text-[11px]">تأخیر زیرنویس</p>
              <div class="flex items-center gap-1">
                <button class="btn-soft min-h-8 !px-2 text-[11px]" onclick={() => app.control('sub_delay_delta', -500)} aria-label="۵۰۰ میلی‌ثانیه عقب‌تر"><span class="ltr">−0.5s</span></button>
                <button class="btn-soft min-h-8 !px-2" onclick={() => app.control('sub_delay_delta', -100)} aria-label="کاهش ۱۰۰ میلی‌ثانیه"><Minus size={12} aria-hidden="true" /></button>
                <span class="ltr tnum min-w-[68px] text-center text-xs text-slate-100">{Math.round(prefs.subDelayMs)} ms</span>
                <button class="btn-soft min-h-8 !px-2" onclick={() => app.control('sub_delay_delta', 100)} aria-label="افزایش ۱۰۰ میلی‌ثانیه"><Plus size={12} aria-hidden="true" /></button>
                <button class="btn-soft min-h-8 !px-2 text-[11px]" onclick={() => app.control('sub_delay_delta', 500)} aria-label="۵۰۰ میلی‌ثانیه جلوتر"><span class="ltr">+0.5s</span></button>
              </div>
            </div>
            <div class="grid grid-cols-2 gap-3">
              <div>
                <p class="label !mb-1 !text-[11px]">اندازهٔ قلم</p>
                <div class="flex items-center gap-1">
                  <button class="btn-soft min-h-8 !px-2" aria-label="کوچک‌تر" onclick={() => app.savePrefs({ subSize: Math.max(16, prefs.subSize - 4) })}><Minus size={12} aria-hidden="true" /></button>
                  <span class="ltr tnum flex-1 text-center text-xs">{prefs.subSize}</span>
                  <button class="btn-soft min-h-8 !px-2" aria-label="بزرگ‌تر" onclick={() => app.savePrefs({ subSize: Math.min(120, prefs.subSize + 4) })}><Plus size={12} aria-hidden="true" /></button>
                </div>
              </div>
              <div>
                <p class="label !mb-1 !text-[11px]">ضخامت حاشیه</p>
                <div class="flex items-center gap-1">
                  <button class="btn-soft min-h-8 !px-2" aria-label="کمتر" onclick={() => app.savePrefs({ subBorder: Math.max(0, prefs.subBorder - 1) })}><Minus size={12} aria-hidden="true" /></button>
                  <span class="ltr tnum flex-1 text-center text-xs">{prefs.subBorder}</span>
                  <button class="btn-soft min-h-8 !px-2" aria-label="بیشتر" onclick={() => app.savePrefs({ subBorder: Math.min(10, prefs.subBorder + 1) })}><Plus size={12} aria-hidden="true" /></button>
                </div>
              </div>
            </div>
            <div class="flex items-center gap-2 text-[11px] text-slate-400">
              <span>رنگ:</span>
              {#each ['#FFFFFF', '#FDE047', '#7DD3FC', '#86EFAC'] as c}
                <button class="h-6 w-6 rounded-full border-2 {prefs.subColor === c ? 'border-[#fb7185]' : 'border-white/15'}" style={`background:${c}`}
                  aria-label={`رنگ ${c}`} aria-pressed={prefs.subColor === c} onclick={() => app.savePrefs({ subColor: c })}></button>
              {/each}
            </div>
            <div>
              <p class="label !mb-1 !text-[11px]">تأخیر صدا</p>
              <div class="flex items-center gap-1">
                <button class="btn-soft min-h-8 !px-2 text-[11px]" onclick={() => app.control('audio_delay_delta', -500)}><span class="ltr">−0.5s</span></button>
                <button class="btn-soft min-h-8 !px-2" onclick={() => app.control('audio_delay_delta', -50)} aria-label="کاهش ۵۰ میلی‌ثانیه"><Minus size={12} aria-hidden="true" /></button>
                <span class="ltr tnum min-w-[68px] text-center text-xs text-slate-100">{Math.round(prefs.audioDelayMs)} ms</span>
                <button class="btn-soft min-h-8 !px-2" onclick={() => app.control('audio_delay_delta', 50)} aria-label="افزایش ۵۰ میلی‌ثانیه"><Plus size={12} aria-hidden="true" /></button>
                <button class="btn-soft min-h-8 !px-2 text-[11px]" onclick={() => app.control('audio_delay_delta', 500)}><span class="ltr">+0.5s</span></button>
              </div>
            </div>
          </div>

          <div class="space-y-3 rounded-xl border border-white/8 bg-white/[0.02] p-3">
            <div>
              <p class="label !mb-1 !text-[11px]">نسبت تصویر</p>
              <div class="flex flex-wrap gap-1">
                {#each aspects as a}
                  <button class="min-h-8 rounded-lg border px-2 text-[11px] {prefs.aspect === a.v ? 'border-transparent bg-[#e11d48] text-white' : 'border-white/10 bg-white/5 text-slate-200 hover:bg-white/10'}"
                    aria-pressed={prefs.aspect === a.v} onclick={() => app.control('aspect', null, a.v ?? 'auto')}>{a.label}</button>
                {/each}
              </div>
            </div>
            <div>
              <p class="label !mb-1 !text-[11px]">حالت نمایش</p>
              <div class="flex flex-wrap gap-1">
                {#each zooms as z}
                  <button class="min-h-8 rounded-lg border px-2 text-[11px] {prefs.zoom === z.v ? 'border-transparent bg-[#e11d48] text-white' : 'border-white/10 bg-white/5 text-slate-200 hover:bg-white/10'}"
                    aria-pressed={prefs.zoom === z.v} onclick={() => app.control('zoom', null, z.v)}>{z.label}</button>
                {/each}
              </div>
            </div>
            <div class="flex flex-wrap gap-1.5">
              <button class="btn-soft min-h-8 !px-2.5 text-[11px]" aria-pressed={snap.ambientMode} onclick={() => app.toggleAmbient()}>نور محیطی {snap.ambientMode ? '(روشن)' : '(خاموش)'}</button>
              <button class="btn-soft min-h-8 !px-2.5 text-[11px]" aria-pressed={snap.miniPlayer} onclick={() => app.toggleMiniPlayer()}>پنجرهٔ کوچک</button>
            </div>
            {#if app.media && app.media.hlsVariants.length > 0}
              <div>
                <p class="label !mb-1 !text-[11px]">کیفیت پخش (HLS)</p>
                <div class="flex flex-wrap gap-1" role="radiogroup" aria-label="انتخاب کیفیت">
                  <button class="min-h-8 rounded-lg border px-2 text-[11px] {(app.media.hlsBitrate ?? 'auto') === 'auto' ? 'border-transparent bg-[#e11d48] text-white' : 'border-white/10 bg-white/5 text-slate-200 hover:bg-white/10'}"
                    role="radio" aria-checked={(app.media.hlsBitrate ?? 'auto') === 'auto'} onclick={() => app.control('hls_bitrate', null, 'auto')}>خودکار</button>
                  {#each app.media.hlsVariants as v}
                    <button class="min-h-8 rounded-lg border px-2 text-[11px] {(app.media.hlsBitrate ?? '') === v.name ? 'border-transparent bg-[#e11d48] text-white' : 'border-white/10 bg-white/5 text-slate-200 hover:bg-white/10'}"
                      role="radio" aria-checked={(app.media.hlsBitrate ?? '') === v.name} onclick={() => app.control('hls_bitrate', null, v.name)}>
                      <span class="ltr tnum">{v.name}{v.resolution ? ` · ${v.resolution[0]}×${v.resolution[1]}` : ''}</span>
                    </button>
                  {/each}
                </div>
                <p class="mt-1 text-[10px] text-slate-500">{app.media.hlsVariants.map((v) => `${v.name} ${formatBitrate(v.bandwidthBps)}`).join(' · ')}</p>
              </div>
            {/if}
            {#if status?.hwdecCurrent || status?.hwdecFailed}
              <p class="text-[11px] text-slate-400">
                رمزگشا: <span class="ltr">{status?.hwdecFailed ? 'نرم‌افزاری' : status?.hwdecCurrent ?? '—'}</span>
                {#if status?.droppedFrames} · افت فریم: <span class="ltr tnum">{status?.droppedFrames}</span>{/if}
              </p>
            {/if}
            <div class="flex flex-wrap gap-1.5 border-t border-white/8 pt-2.5">
              <button class="btn-ghost min-h-8 !px-2.5 text-[11px]" onclick={() => { app.closeSheet(); app.openDialog('shortcuts'); }}><Keyboard size={13} aria-hidden="true" /> میان‌برها (؟)</button>
              <button class="btn-ghost min-h-8 !px-2.5 text-[11px]" onclick={() => { app.closeSheet(); app.setView('diagnostics'); }}><Activity size={13} aria-hidden="true" /> تشخیص هم‌گام‌سازی</button>
            </div>
          </div>
        </div>
      {/if}
    </div>
  </div>
</div>

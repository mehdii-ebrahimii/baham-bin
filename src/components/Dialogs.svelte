<script lang="ts">
  import {
    X, Link as LinkIcon, Keyboard, Save, CircleAlert, Info, MonitorUp, Sparkles, Settings as SettingsIcon, House,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';

  let urlInput = $state('');
  let urlErr = $state('');
  let playlistName = $state('');
  let lastName = '';
  $effect(() => {
    const kind = app.dialog;
    if (kind === lastName) return;
    lastName = kind;
    urlErr = '';
    if (kind === 'save_playlist') playlistName = '';
  });

  const shown = $derived(app.dialog === 'url' || app.dialog === 'shortcuts' || app.dialog === 'save_playlist');
  const title = $derived.by(() => {
    switch (app.dialog) {
      case 'url': return { title: 'باز کردن نشانی ویدیو', sub: 'لینک مستقیم فایل، HLS (m3u8) یا DASH (mpd)' };
      case 'shortcuts': return { title: 'میان‌برها و گزینه‌های بیشتر', sub: '' };
      case 'save_playlist': return { title: 'ذخیرهٔ پلی‌لیست در کتابخانه', sub: '' };
      default: return { title: '', sub: '' };
    }
  });
  const wide = $derived(app.dialog === 'shortcuts');

  function submitUrl() {
    const u = urlInput.trim();
    if (!u) { urlErr = 'نشانی را وارد کنید.'; return; }
    if (!/^https?:\/\//i.test(u)) { urlErr = 'فقط نشانی‌های http:// یا https:// پذیرفته می‌شوند.'; return; }
    if (u.length > 2048) { urlErr = 'نشانی بیش از حد طولانی است.'; return; }
    urlErr = '';
    void app.openUrl(u);
  }
</script>

{#if shown}
  <div class="anim-fade fixed inset-0 z-50 flex items-center justify-center bg-black/80 p-4 backdrop-blur-sm" role="dialog" aria-modal="true" aria-label={title.title}
    onclick={(e) => { if (e.target === e.currentTarget) app.closeDialog(); }}>
    <div class="anim-pop flex max-h-[90vh] w-full flex-col overflow-hidden rounded-3xl border border-white/10 bg-[#0e0e11] shadow-2xl shadow-black/70 {wide ? 'max-w-2xl' : 'max-w-lg'}">
      <div class="flex items-start justify-between gap-3 border-b border-white/8 px-5 py-4">
        <div>
          <h2 class="text-base font-semibold text-white">{title.title}</h2>
          {#if title.sub}<p class="mt-0.5 text-xs leading-5 text-slate-400">{title.sub}</p>{/if}
        </div>
        <button class="icon-btn !h-9 !w-9" aria-label="بستن پنجره" onclick={() => app.closeDialog()}><X size={17} aria-hidden="true" /></button>
      </div>

      <div class="overflow-y-auto p-5">
        {#if app.dialog === 'url'}
          <form onsubmit={(e) => { e.preventDefault(); submitUrl(); }} class="space-y-3">
            <label class="label" for="dlg-url">نشانی ویدیو</label>
            <input id="dlg-url" class="input ltr font-mono text-xs" dir="ltr" autofocus spellcheck="false" placeholder="https://example.com/video.mp4  یا  …/master.m3u8  یا  …/manifest.mpd" bind:value={urlInput} aria-invalid={urlErr ? 'true' : undefined} />
            {#if urlErr}<p class="flex items-center gap-1.5 text-xs text-rose-300" role="alert"><CircleAlert size={14} aria-hidden="true" /> {urlErr}</p>{/if}
            <div class="rounded-xl border border-white/8 bg-white/[0.03] p-3 text-[11px] leading-6 text-slate-400">
              <p class="flex items-center gap-1.5 text-slate-200"><Info size={13} aria-hidden="true" /> چه چیزی پشتیبانی می‌شود؟</p>
              <p>• فایل مستقیم MP4 / WebM / MKV و مانند آن (با پشتیبانی Range و پیمایش سریع)</p>
              <p>• HLS (<span class="ltr">.m3u8</span>): نسخهٔ اصلی و کیفیت‌ها شناسایی و در تنظیمات قابل انتخاب می‌شوند</p>
              <p>• DASH (<span class="ltr">.mpd</span>): شناسایی مدت و کیفیت‌ها؛ پخش خودکار با موتور</p>
              <p>• پخش زنده (Live) پخش می‌شود اما از هم‌گام‌سازی زمانی دقیق خارج است و برای نشست مشترک مسدود می‌شود.</p>
            </div>
            <button class="btn-primary w-full text-sm" type="submit"><LinkIcon size={16} aria-hidden="true" /> باز کردن و پخش</button>
            <p class="text-[11px] leading-5 text-slate-500">نشانی فقط روی همین دستگاه برای پخش استفاده می‌شود و هرگز برای هم‌تماشا فرستاده نمی‌شود.</p>
          </form>

        {:else if app.dialog === 'shortcuts'}
          <div class="space-y-4">
            <div class="grid gap-x-6 gap-y-1.5 text-xs sm:grid-cols-2">
              {#each [
                ['Space / K / کلیک روی ویدیو', 'پخش / توقف'],
                ['← / →', '۵ ثانیه عقب / جلو'],
                ['Shift + ← / →', '۳۰ ثانیه عقب / جلو'],
                ['↑ / ↓', 'افزایش / کاهش صدا'],
                ['M', 'بی‌صدا / باز کردن صدا'],
                ['F / دوبار کلیک', 'تمام‌صفحه'],
                ['Esc', 'بستن پنجره/منو/چت، خروج از تمام‌صفحه یا بستن پنل'],
                ['S', 'روشن/خاموش کردن زیرنویس'],
                ['A', 'تعویض ترک صدا'],
                ['C', 'تعویض ترک زیرنویس'],
                ['[ / ]', 'کاهش / افزایش سرعت پخش'],
                ['چرخ ماوس', 'پرش ۵ ثانیه‌ای (با Shift: ۳۰ ثانیه)'],
                ['؟', 'همین راهنما'],
              ] as [k, v]}
                <div class="flex items-center justify-between gap-3 border-b border-white/5 py-1.5">
                  <span class="text-slate-300">{v}</span>
                  <kbd class="ltr tnum rounded-md border border-white/10 bg-white/5 px-2 py-0.5 font-mono text-[11px] text-slate-200">{k}</kbd>
                </div>
              {/each}
            </div>
            <p class="text-[11px] leading-5 text-slate-500">میان‌برها وقتی روی سطح ویدیو هستید توسط موتور پخش و وقتی روی کنترل‌ها هستید توسط رابط کاربری پردازش می‌شوند؛ هر دو به یک مسیر فرمان می‌رسند.</p>
            <div class="flex flex-wrap gap-2 border-t border-white/8 pt-4">
              <button class="btn-soft min-h-10 text-xs" onclick={() => { void app.toggleMiniPlayer(); }}><MonitorUp size={15} aria-hidden="true" /> پنجرهٔ کوچک همیشه‌رو</button>
              <button class="btn-soft min-h-10 text-xs" onclick={() => { void app.toggleAmbient(); }}><Sparkles size={15} aria-hidden="true" /> نور محیطی</button>
              <button class="btn-soft min-h-10 text-xs" onclick={() => { app.closeDialog(); app.setView('settings'); }}><SettingsIcon size={15} aria-hidden="true" /> تنظیمات</button>
              <button class="btn-ghost min-h-10 text-xs" onclick={() => { app.closeDialog(); app.setView('home'); }}><House size={15} aria-hidden="true" /> صفحهٔ خانه</button>
            </div>
          </div>

        {:else if app.dialog === 'save_playlist'}
          <form onsubmit={(e) => { e.preventDefault(); void app.playlistSave(playlistName); }} class="space-y-3">
            <label class="label" for="pl-name">نام پلی‌لیست ({app.snapshot?.playlist.length ?? 0} آیتم)</label>
            <input id="pl-name" class="input" maxlength="60" autofocus placeholder="مثلاً: سه‌گانهٔ فیلم‌های موردعلاقه" bind:value={playlistName} />
            <button class="btn-primary w-full text-sm" type="submit"><Save size={16} aria-hidden="true" /> ذخیره در کتابخانه</button>
            <p class="text-[11px] leading-5 text-slate-500">پلی‌لیست‌های ذخیره‌شده در «کتابخانه» و پنل پلی‌لیست در دسترس‌اند.</p>
          </form>
        {/if}
      </div>
    </div>
  </div>
{/if}

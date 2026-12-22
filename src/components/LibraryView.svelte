<script lang="ts">
  import { onMount } from 'svelte';
  import {
    ArrowRight, History as HistoryIcon, ListVideo, Heart, Bookmark, Radio, RefreshCw, Play, Trash2, FolderSearch,
    Film, Clock, BookmarkPlus, Info,
  } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatAgo, formatLocalDateTime, formatTime, sourceKindLabel } from '../lib/format';

  onMount(() => { void app.refreshLibrary(); });

  type Tab = 'history' | 'playlists' | 'favorites' | 'bookmarks' | 'sessions';
  let tab = $state<Tab>('history');
  const lib = $derived(app.library);
  const snap = $derived(app.snapshot!);
  const tabs: { v: Tab; label: string; count: number }[] = $derived([
    { v: 'history', label: 'تاریخچه', count: lib.history.length },
    { v: 'playlists', label: 'پلی‌لیست‌ها', count: lib.playlists.length },
    { v: 'favorites', label: 'علاقه‌مندی‌ها', count: lib.favorites.length },
    { v: 'bookmarks', label: 'نشانک‌ها', count: lib.bookmarks.length },
    { v: 'sessions', label: 'نشست‌ها', count: lib.sessions.length },
  ]);

  function progress(e: { positionMs: number; durationMs: number | null }): number {
    if (!e.durationMs || e.durationMs <= 0) return 0;
    return Math.max(0, Math.min(100, (e.positionMs / e.durationMs) * 100));
  }
  function shortSource(s: string): string {
    if (s.startsWith('http://') || s.startsWith('https://')) {
      return s.split('?')[0].split('/').slice(0, 3).join('/') + '/…';
    }
    return s.split('/').slice(-1)[0] ?? s;
  }
  function titleForSource(s: string): string {
    const h = lib.history.find((x) => x.source === s);
    if (h) return h.title;
    return shortSource(s);
  }
  function roleLabel(r: string): string {
    return r === 'host' ? 'میزبان' : r === 'guest' ? 'مهمان' : r;
  }
  async function addBookmarkFromCurrent() {
    const m = app.media;
    if (!m) { app.notify('warning', 'فیلمی باز نیست.'); return; }
    await app.bookmarkAdd(m.displaySource, m.title, app.positionMs, null);
  }
  let confirmClear = $state(false);
  async function clearHistory() {
    if (!confirmClear) { confirmClear = true; setTimeout(() => (confirmClear = false), 3500); return; }
    confirmClear = false;
    await app.historyClear();
  }
</script>

<div class="h-full overflow-y-auto">
  <div class="mx-auto max-w-5xl px-5 pb-16 pt-5 sm:px-8">
    <header class="mb-5 flex flex-wrap items-center justify-between gap-3">
      <div class="flex items-center gap-3">
        <button class="icon-btn" aria-label="بازگشت" onclick={() => app.setView(app.mediaLoaded ? 'player' : 'home')}><ArrowRight size={19} aria-hidden="true" /></button>
        <div>
          <h1 class="flex items-center gap-2 text-lg font-bold text-white"><HistoryIcon size={19} class="text-rose-300" aria-hidden="true" /> کتابخانه</h1>
          <p class="text-xs text-slate-400">تاریخچه، پلی‌لیست‌ها، علاقه‌مندی‌ها، نشانک‌ها و نشست‌ها — همه فقط روی همین دستگاه ذخیره می‌شوند.</p>
        </div>
      </div>
      <div class="flex flex-wrap items-center gap-2">
        <button class="btn-soft min-h-10 text-xs" onclick={addBookmarkFromCurrent} disabled={!app.mediaLoaded}><BookmarkPlus size={15} aria-hidden="true" /> نشانک از موقعیت فعلی</button>
        <button class="btn-soft min-h-10 text-xs" onclick={() => app.refreshLibrary()}><RefreshCw size={15} aria-hidden="true" /> تازه‌سازی</button>
      </div>
    </header>

    <div class="mb-5 flex flex-wrap gap-1.5" role="tablist" aria-label="بخش‌های کتابخانه">
      {#each tabs as t2}
        <button role="tab" aria-selected={tab === t2.v} class="btn min-h-10 rounded-xl px-3.5 text-xs {tab === t2.v ? 'bg-[#e11d48] text-white' : 'border border-white/10 bg-white/[0.03] text-slate-300 hover:bg-white/[0.07]'}" onclick={() => (tab = t2.v)}>
          {t2.label} <span class="ltr tnum rounded-md bg-black/25 px-1.5 text-[10px]">{t2.count}</span>
        </button>
      {/each}
    </div>

    {#if tab === 'history'}
      <section aria-label="تاریخچهٔ تماشا">
        <div class="mb-2 flex items-center justify-end">
          <button class="btn-ghost min-h-9 !px-3 text-xs {confirmClear ? '!bg-rose-500/20 !text-rose-200' : ''}" disabled={lib.history.length === 0} onclick={clearHistory}><Trash2 size={14} aria-hidden="true" /> {confirmClear ? 'مطمئنید؟ پاک کن' : 'پاک کردن تاریخچه'}</button>
        </div>
        {#if lib.history.length === 0}
          <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm text-slate-500">تاریخچه خالی است. فیلم‌هایی که باز می‌کنید اینجا با موقعیت ادامه ذخیره می‌شوند.</div>
        {:else}
          <div class="space-y-2">
            {#each lib.history as e (e.source)}
              {@const fav = lib.favorites.includes(e.source)}
              <div class="card flex items-center gap-3 p-3.5">
                <button class="group flex min-w-0 flex-1 items-center gap-3.5 text-start" onclick={() => app.openPath(e.source)} aria-label={`پخش ${e.title}`}>
                  <span class="grid h-12 w-12 shrink-0 place-items-center rounded-xl bg-white/5 text-slate-300 transition-colors group-hover:bg-[#e11d48]/20 group-hover:text-rose-200"><Play size={18} aria-hidden="true" /></span>
                  <span class="min-w-0 flex-1">
                    <span class="line-clamp-1 text-sm font-medium text-slate-100">{e.title} {#if e.finished}<span class="chip !px-1.5 !py-0 text-[10px]">تمام‌شده</span>{/if}</span>
                    <span class="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-slate-400">
                      <span>{sourceKindLabel(e.sourceKind)}</span>
                      {#if e.resolution}<span class="ltr tnum">{e.resolution}</span>{/if}
                      {#if e.codec}<span class="ltr">{e.codec}</span>{/if}
                      {#if e.durationMs}<span class="ltr tnum">{formatTime(e.positionMs, false)} / {formatTime(e.durationMs, false)}</span>{/if}
                      <span>{formatLocalDateTime(e.updatedAtMs)}</span>
                    </span>
                    {#if e.durationMs && e.durationMs > 0}
                      <span class="mt-1.5 block h-1 w-full overflow-hidden rounded-full bg-white/8" dir="ltr"><span class="block h-full rounded-full bg-[#e11d48]/80" style={`width:${progress(e)}%`}></span></span>
                    {/if}
                  </span>
                </button>
                <button class="icon-btn !h-9 !w-9" aria-label={fav ? 'حذف از علاقه‌مندی‌ها' : 'افزودن به علاقه‌مندی‌ها'} aria-pressed={fav} onclick={() => app.favoriteSet(e.source, !fav)}>
                  <Heart size={17} class={fav ? 'text-rose-400' : ''} fill={fav ? 'currentColor' : 'none'} aria-hidden="true" />
                </button>
                <button class="icon-btn !h-9 !w-9" aria-label={`حذف ${e.title} از تاریخچه`} onclick={() => app.historyRemove(e.source)}><Trash2 size={16} aria-hidden="true" /></button>
              </div>
            {/each}
          </div>
        {/if}
      </section>

    {:else if tab === 'playlists'}
      <section aria-label="پلی‌لیست‌های ذخیره‌شده">
        {#if lib.playlists.length === 0}
          <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm leading-7 text-slate-500">
            پلی‌لیستی ذخیره نکرده‌اید. چند فایل را با هم باز کنید، سپس از نوار کنترل → «پلی‌لیست» → «ذخیره در کتابخانه» استفاده کنید.
          </div>
        {:else}
          <div class="grid gap-2 sm:grid-cols-2">
            {#each lib.playlists as pl (pl.id)}
              <div class="card flex items-center justify-between gap-3 p-4">
                <div class="min-w-0">
                  <p class="flex items-center gap-2 text-sm font-medium text-slate-100"><ListVideo size={16} class="text-rose-300" aria-hidden="true" /><span class="truncate">{pl.name}</span></p>
                  <p class="mt-1 text-[11px] text-slate-500"><span class="ltr tnum">{pl.itemCount}</span> آیتم · ساخته‌شده {formatLocalDateTime(pl.createdAtMs)}</p>
                </div>
                <div class="flex shrink-0 gap-1.5">
                  <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.playlistLoad(pl.id)}><FolderSearch size={14} aria-hidden="true" /> پخش</button>
                  <button class="icon-btn !h-9 !w-9" aria-label={`حذف پلی‌لیست ${pl.name}`} onclick={() => app.playlistDelete(pl.id)}><Trash2 size={15} aria-hidden="true" /></button>
                </div>
              </div>
            {/each}
          </div>
        {/if}
      </section>

    {:else if tab === 'favorites'}
      <section aria-label="علاقه‌مندی‌ها">
        {#if lib.favorites.length === 0}
          <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm text-slate-500">هنوز فیلمی را به علاقه‌مندی‌ها اضافه نکرده‌اید. از دکمهٔ قلب کنار فیلم‌ها یا نوار کنترل استفاده کنید.</div>
        {:else}
          <div class="space-y-2">
            {#each lib.favorites as src (src)}
              <div class="card flex items-center justify-between gap-3 p-3.5">
                <button class="flex min-w-0 flex-1 items-center gap-3 text-start" onclick={() => app.openPath(src)}>
                  <span class="grid h-10 w-10 shrink-0 place-items-center rounded-xl bg-rose-500/12 text-rose-300"><Heart size={17} fill="currentColor" aria-hidden="true" /></span>
                  <span class="min-w-0"><span class="line-clamp-1 text-sm text-slate-100">{titleForSource(src)}</span><span class="ltr block truncate text-[11px] text-slate-500">{shortSource(src)}</span></span>
                </button>
                <button class="btn-ghost min-h-9 !px-3 text-xs" onclick={() => app.favoriteSet(src, false)}>حذف از علاقه‌مندی‌ها</button>
              </div>
            {/each}
          </div>
        {/if}
      </section>

    {:else if tab === 'bookmarks'}
      <section aria-label="نشانک‌ها">
        {#if lib.bookmarks.length === 0}
          <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm leading-7 text-slate-500">نشانکی ثبت نشده است. هنگام تماشا، از «نشانک از موقعیت فعلی» در همین صفحه یا دکمهٔ نشانک در نوار کنترل استفاده کنید.</div>
        {:else}
          <div class="space-y-2">
            {#each lib.bookmarks as b (b.id)}
              <div class="card flex items-center justify-between gap-3 p-3.5">
                <button class="flex min-w-0 flex-1 items-center gap-3 text-start" onclick={() => app.openPath(b.source)}>
                  <span class="ltr tnum grid h-11 w-16 shrink-0 place-items-center rounded-xl bg-amber-500/12 text-xs font-medium text-amber-200">{formatTime(b.positionMs, false)}</span>
                  <span class="min-w-0">
                    <span class="line-clamp-1 text-sm text-slate-100">{b.title}</span>
                    {#if b.note}<span class="line-clamp-2 text-xs text-slate-300">{b.note}</span>{/if}
                    <span class="ltr block truncate text-[11px] text-slate-500">{shortSource(b.source)} · {formatLocalDateTime(b.createdAtMs)}</span>
                  </span>
                </button>
                <div class="flex shrink-0 gap-1">
                  <button class="btn-soft min-h-9 !px-3 text-xs" onclick={() => app.openPath(b.source)}><Play size={14} aria-hidden="true" /> باز کردن</button>
                  <button class="icon-btn !h-9 !w-9" aria-label="حذف نشانک" onclick={() => app.bookmarkRemove(b.id)}><Trash2 size={15} aria-hidden="true" /></button>
                </div>
              </div>
            {/each}
          </div>
        {/if}
      </section>

    {:else if tab === 'sessions'}
      <section aria-label="تاریخچهٔ نشست‌ها">
        {#if lib.sessions.length === 0}
          <div class="rounded-2xl border border-dashed border-white/10 p-8 text-center text-sm text-slate-500">هنوز نشستی برگزار نشده است. نشست‌های میزبانی، مهمانی و هم‌ترازی دستی اینجا ثبت می‌شوند.</div>
        {:else}
          <div class="space-y-2">
            {#each lib.sessions as s (s.id ?? s.sessionId + s.startedAtMs)}
              <div class="card flex flex-wrap items-center justify-between gap-2 p-3.5 text-xs">
                <div class="min-w-0">
                  <p class="flex flex-wrap items-center gap-2 text-sm text-slate-100">
                    <Radio size={15} class="text-rose-300" aria-hidden="true" />
                    <span class="ltr tnum">{s.sessionId}</span>
                    <span class="chip !py-0.5">{roleLabel(s.role)}</span>
                    {#if s.mediaTitle}<span class="chip !py-0.5">«{s.mediaTitle}»</span>{/if}
                  </p>
                  <p class="mt-1 flex flex-wrap gap-x-2 text-[11px] text-slate-500">
                    <span>شروع: {formatLocalDateTime(s.startedAtMs)}</span>
                    {#if s.endedAtMs}<span>· پایان: {formatLocalDateTime(s.endedAtMs)}</span><span>· مدت {formatTime(Math.max(0, s.endedAtMs - s.startedAtMs), false)}</span>{:else}<span>· در جریان / بدون پایان ثبت‌شده ({formatAgo(snap.nowMs - s.startedAtMs)})</span>{/if}
                    {#if s.peerName}<span>· طرف مقابل: {s.peerName}</span>{/if}
                    {#if s.summary}<span class="ltr">· {s.summary}</span>{/if}
                  </p>
                </div>
                <span class="chip ltr">{s.mode}</span>
              </div>
            {/each}
          </div>
        {/if}
      </section>
    {/if}

    <p class="mt-8 flex items-start gap-1.5 text-[11px] leading-5 text-slate-500"><Info size={13} class="mt-1 shrink-0" aria-hidden="true" /> همهٔ این داده‌ها در پایگاه‌دادهٔ محلی <span class="ltr">SQLite</span> روی همین دستگاه نگهداری می‌شوند و هرگز ارسال نمی‌شوند. پاک کردن تاریخچه یا حذف یک مورد بلافاصله روی پایگاه‌داده اعمال می‌شود.</p>
  </div>
</div>

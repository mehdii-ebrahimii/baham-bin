<script lang="ts">
  import { X, ListVideo, Play, Trash2, Save, FolderOpen, ListPlus, FolderSearch, Lock } from 'lucide-svelte';
  import { app } from '../lib/store.svelte';
  import { formatTime, sourceKindLabel } from '../lib/format';

  const snap = $derived(app.snapshot!);
  const locked = $derived(app.mode === 'host' || app.mode === 'guest');
  let confirmClear = $state(false);

  async function clearPlaylist() {
    if (!confirmClear) { confirmClear = true; setTimeout(() => (confirmClear = false), 3000); return; }
    confirmClear = false;
    await app.playlistClear();
  }
</script>

<div class="flex h-full flex-col">
  <div class="sticky top-0 z-10 flex items-center justify-between gap-2 border-b border-white/8 bg-[#08080a]/95 px-4 py-3 backdrop-blur">
    <div class="flex items-center gap-2">
      <span class="grid h-8 w-8 place-items-center rounded-lg bg-white/6 text-slate-200"><ListVideo size={16} aria-hidden="true" /></span>
      <div>
        <p class="text-sm font-semibold text-white">پلی‌لیست</p>
        <p class="text-[11px] text-slate-500">{snap.playlistName ? `«${snap.playlistName}»` : 'پلی‌لیست فعلی'} · {snap.playlist.length} آیتم</p>
      </div>
    </div>
    <button class="icon-btn !h-9 !w-9" aria-label="بستن پنل" onclick={() => (app.panel = 'none')}><X size={17} aria-hidden="true" /></button>
  </div>

  <div class="flex-1 space-y-5 p-4">
    {#if locked}
      <p class="flex items-center gap-1.5 rounded-xl border border-amber-400/25 bg-amber-500/5 p-2.5 text-[11px] leading-5 text-amber-100">
        <Lock size={13} aria-hidden="true" /> در نشست شبکه‌ای، فیلم نشست از سوی میزبان تعیین می‌شود و پلی‌لیست محلی قفل است.
      </p>
    {/if}

    <section>
      {#if snap.playlist.length === 0}
        <div class="rounded-2xl border border-dashed border-white/10 p-5 text-center text-xs leading-6 text-slate-500">
          پلی‌لیستی وجود ندارد. با «باز کردن فایل» چند فیلم را یک‌جا انتخاب کنید یا فایل‌ها را با Drag &amp; Drop رها کنید.
        </div>
        <button class="btn-soft mt-3 w-full text-xs" onclick={() => app.openFiles()}><FolderOpen size={15} aria-hidden="true" /> انتخاب چند فایل</button>
      {:else}
        <div class="space-y-1.5" role="list" aria-label="آیتم‌های پلی‌لیست">
          {#each snap.playlist as item, i (i + item.displaySource)}
            {@const current = i === snap.playlistIndex}
            <div class="group flex items-center gap-2 rounded-xl border px-2.5 py-2 transition-colors {current ? 'border-[#fb7185]/40 bg-[#e11d48]/10' : 'border-transparent hover:bg-white/[0.04]'}">
              <button class="flex min-w-0 flex-1 items-center gap-2.5 text-start" disabled={locked} onclick={() => app.playlistPlay(i)} aria-label={`پخش ${item.title}`} aria-current={current ? 'true' : undefined}>
                <span class="ltr tnum grid h-8 w-8 shrink-0 place-items-center rounded-lg text-xs {current ? 'bg-[#e11d48] text-white' : 'bg-white/5 text-slate-400'}">
                  {#if current}<Play size={13} fill="currentColor" aria-hidden="true" />{:else}{i + 1}{/if}
                </span>
                <span class="min-w-0 flex-1">
                  <span class="line-clamp-1 text-[13px] {current ? 'font-medium text-white' : 'text-slate-200'}">{item.title || 'بدون عنوان'}</span>
                  <span class="mt-0.5 flex items-center gap-1.5 text-[11px] text-slate-500">
                    <span>{sourceKindLabel(item.sourceKind)}</span>
                    {#if item.durationMs}<span class="ltr tnum">· {formatTime(item.durationMs, false)}</span>{/if}
                  </span>
                </span>
              </button>
              <button class="icon-btn !h-8 !w-8 opacity-60 group-hover:opacity-100" disabled={locked} aria-label={`حذف ${item.title} از پلی‌لیست`} onclick={() => app.playlistRemove(i)}>
                <Trash2 size={15} aria-hidden="true" />
              </button>
            </div>
          {/each}
        </div>
        {#if !locked}
          <div class="mt-3 flex flex-wrap gap-2">
            <button class="btn-soft min-h-9 flex-1 !px-3 text-xs" onclick={() => app.openDialog('save_playlist')}><Save size={14} aria-hidden="true" /> ذخیره در کتابخانه</button>
            <button class="btn-ghost min-h-9 !px-3 text-xs {confirmClear ? '!bg-rose-500/20 !text-rose-200' : ''}" onclick={clearPlaylist}><Trash2 size={14} aria-hidden="true" /> {confirmClear ? 'مطمئنید؟ پاک کن' : 'پاک کردن'}</button>
          </div>
          <p class="mt-2 text-[11px] leading-5 text-slate-500">پخش خودکار فیلم بعدی در تنظیمات («پخش خودکار فیلم بعدی») قابل خاموش کردن است.</p>
        {/if}
      {/if}
    </section>

    <section>
      <h3 class="section-title"><ListPlus size={15} class="text-rose-300" aria-hidden="true" /> پلی‌لیست‌های ذخیره‌شده <span class="chip">{app.library.playlists.length}</span></h3>
      {#if app.library.playlists.length === 0}
        <p class="rounded-xl border border-dashed border-white/10 p-3 text-[11px] leading-5 text-slate-500">هنوز پلی‌لیستی ذخیره نکرده‌اید.</p>
      {:else}
        <div class="space-y-1.5">
          {#each app.library.playlists as pl (pl.id)}
            <div class="card flex items-center justify-between gap-2 p-2.5">
              <div class="min-w-0">
                <p class="truncate text-[13px] font-medium text-slate-100">{pl.name}</p>
                <p class="text-[11px] text-slate-500"><span class="ltr tnum">{pl.itemCount}</span> آیتم</p>
              </div>
              <div class="flex shrink-0 gap-1">
                <button class="btn-soft min-h-8 !px-2.5 text-[11px]" disabled={locked} onclick={() => app.playlistLoad(pl.id)}><FolderSearch size={13} aria-hidden="true" /> بارگذاری</button>
                <button class="icon-btn !h-8 !w-8" aria-label={`حذف پلی‌لیست ${pl.name}`} onclick={() => app.playlistDelete(pl.id)}><Trash2 size={14} aria-hidden="true" /></button>
              </div>
            </div>
          {/each}
        </div>
      {/if}
    </section>
  </div>
</div>

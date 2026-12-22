import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

// Svelte 5 auto-detects runes mode per component: our sources use runes, while
// third-party legacy components (lucide-svelte) keep compiling in legacy mode.
export default {
  preprocess: vitePreprocess(),
  compilerOptions: {
    runes: undefined,
  },
};

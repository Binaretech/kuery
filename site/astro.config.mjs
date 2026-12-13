import { defineConfig } from 'astro/config';

export default defineConfig({
  site: 'https://binaretech.github.io',
  base: '/kuery/',
  output: 'static',
  devToolbar: { enabled: false },
  // Keep animation-timeline separate. Folding scroll() into the animation
  // shorthand disables the parallax and progress bar in Chromium.
  vite: { build: { cssMinify: false } },
});

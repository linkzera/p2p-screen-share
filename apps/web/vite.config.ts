import { defineConfig } from 'vite';

import { cloudflare } from '@cloudflare/vite-plugin';

export default defineConfig({
  build: {
    sourcemap: false,
  },

  plugins: [cloudflare()],
});

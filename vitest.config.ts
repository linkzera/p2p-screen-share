import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    projects: [
      'packages/shared/vitest.config.ts',
      'apps/signaling/vitest.config.ts',
      'apps/web/vitest.config.ts',
    ],
  },
});

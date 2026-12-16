import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    pool: 'threads',
    coverage: {
      provider: 'v8',
      reporter: ['text'],
      reportsDirectory: './coverage',
      thresholds: { lines: 70, branches: 65, statements: 70, functions: 90 },
      include: ['src/**/*.ts'],
      exclude: ['src/**/*.test.ts'],
    },
  },
});

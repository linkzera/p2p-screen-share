import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    pool: 'threads',
    coverage: {
      provider: 'v8',
      reporter: ['text'],
      reportsDirectory: './coverage',
      thresholds: { lines: 80, branches: 70, statements: 80, functions: 80 },
      include: ['src/**/*.ts'],
      // index.ts is the process entrypoint (starts listening on import).
      exclude: ['src/**/*.test.ts', 'src/index.ts'],
    },
  },
});

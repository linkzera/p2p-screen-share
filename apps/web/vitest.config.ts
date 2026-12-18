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
      // main.ts é o bootstrap de DOM (sem testes unitários, como o index.ts do signaling).
      exclude: ['src/**/*.test.ts', 'src/main.ts', 'src/vite-env.d.ts'],
    },
  },
});

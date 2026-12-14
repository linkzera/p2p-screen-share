import { readdirSync, rmSync, statSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { join, resolve } from 'node:path';

const RUST_DIR = resolve(import.meta.dirname, '..', 'rust');
const TARGET_DIR = join(RUST_DIR, 'target');
const DEBUG_DIR = join(TARGET_DIR, 'debug');

const GIB = 1024 ** 3;
const DEBUG_LIMIT_BYTES = Number(process.env.RUST_GC_DEBUG_GB ?? 8) * GIB;
const TOTAL_LIMIT_BYTES = Number(process.env.RUST_GC_TOTAL_GB ?? 15) * GIB;

function dirSizeBytes(dir) {
  let total = 0;
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return 0;
  }
  for (const entry of entries) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      total += dirSizeBytes(full);
    } else if (entry.isFile()) {
      try {
        total += statSync(full).size;
      } catch {
        // Ignore transient files
      }
    }
  }
  return total;
}

function formatGiB(bytes) {
  return `${(bytes / GIB).toFixed(2)} GiB`;
}

const debugBytes = dirSizeBytes(DEBUG_DIR);
if (debugBytes > DEBUG_LIMIT_BYTES) {
  console.log(`[rust-gc] target/debug (${formatGiB(debugBytes)}) excedeu o limite; limpando...`);
  rmSync(DEBUG_DIR, { recursive: true, force: true });
}

const totalBytes = dirSizeBytes(TARGET_DIR);
if (totalBytes > TOTAL_LIMIT_BYTES) {
  console.log(
    `[rust-gc] rust/target (${formatGiB(totalBytes)}) excedeu o limite; executando cargo clean...`,
  );
  execFileSync('cargo', ['clean'], { cwd: RUST_DIR, stdio: 'inherit' });
}

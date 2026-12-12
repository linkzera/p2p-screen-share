import { createSignalingServer } from './server.js';

const port = Number(process.env.PORT ?? 8787);
const host = process.env.HOST ?? '0.0.0.0';

const handle = await createSignalingServer(port, host, {
  trustProxy: process.env.TRUST_PROXY === '1',
}).catch((err) => {
  console.error('[signaling] failed to start:', err);
  process.exit(1);
});

console.log(`[signaling] listening on ws://${host}:${handle.port}`);

let shuttingDown = false;
async function shutdown(signal: string): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  console.log(`[signaling] received ${signal}, shutting down...`);
  const forceExit = setTimeout(() => process.exit(1), 10_000);
  forceExit.unref();
  try {
    await handle.close();
    process.exit(0);
  } catch (err) {
    console.error('[signaling] error during shutdown:', err);
    process.exit(1);
  }
}

process.on('SIGTERM', () => void shutdown('SIGTERM'));
process.on('SIGINT', () => void shutdown('SIGINT'));

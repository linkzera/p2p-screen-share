import { createSignalingServer } from './server.js';

const port = Number(process.env.PORT ?? 8787);
const host = process.env.HOST ?? '0.0.0.0';

createSignalingServer(port, host)
  .then((handle) => {
    console.log(`[signaling] listening on ws://${host}:${handle.port}`);
  })
  .catch((err) => {
    console.error('[signaling] failed to start:', err);
    process.exit(1);
  });

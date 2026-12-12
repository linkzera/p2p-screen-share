# syntax=docker/dockerfile:1

FROM node:24-alpine AS builder
WORKDIR /app

COPY package.json package-lock.json ./
COPY packages/shared/package.json ./packages/shared/package.json
COPY apps/signaling/package.json ./apps/signaling/package.json

RUN npm ci --workspace=@p2p/shared --workspace=@p2p/signaling

COPY packages/shared ./packages/shared
COPY apps/signaling ./apps/signaling

RUN npm --workspace=@p2p/shared run build && npm --workspace=@p2p/signaling run build

FROM node:24-alpine AS runner
WORKDIR /app

ENV NODE_ENV=production
ENV PORT=8787
ENV HOST=0.0.0.0

COPY package.json package-lock.json ./
COPY packages/shared/package.json ./packages/shared/package.json
COPY apps/signaling/package.json ./apps/signaling/package.json

# Production dependencies only in the runner image (no typescript/vitest/tsx).
RUN npm ci --omit=dev --workspace=@p2p/shared --workspace=@p2p/signaling --ignore-scripts

COPY --from=builder /app/packages/shared/dist ./packages/shared/dist
COPY --from=builder /app/apps/signaling/dist ./apps/signaling/dist

USER node
EXPOSE 8787

HEALTHCHECK --interval=30s --timeout=3s --start-period=10s --retries=3 \
  CMD wget -qO- "http://127.0.0.1:${PORT:-8787}/healthz" >/dev/null || exit 1

CMD ["node", "apps/signaling/dist/index.js"]

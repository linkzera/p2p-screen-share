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

COPY --from=builder /app/package.json ./package.json
COPY --from=builder /app/node_modules ./node_modules
COPY --from=builder /app/packages/shared/package.json ./packages/shared/package.json
COPY --from=builder /app/packages/shared/dist ./packages/shared/dist
COPY --from=builder /app/apps/signaling/package.json ./apps/signaling/package.json
COPY --from=builder /app/apps/signaling/dist ./apps/signaling/dist

USER node
EXPOSE 8787

CMD ["node", "apps/signaling/dist/index.js"]

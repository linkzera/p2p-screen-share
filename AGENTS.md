# AGENTS.md — Salinha P2P (contexto local do projeto)

> Regras universais de engenharia (prioridades, segurança, gates, git) vivem no `AGENTS.md` global aplicado a todos os agentes. Este arquivo contém apenas o contexto específico deste repositório.

## 1. Stack e Runtime

- Monorepo npm workspaces: `packages/shared`, `apps/signaling`, `apps/desktop`.
- Node >= 20 (CI/Docker: Node 24). Electron + React 19 + Vite (renderer); servidor de sinalização `ws` sobre `node:http`.
- Áudio nativo: Linux via PipeWire/PulseAudio (`pw-record`/`parecord`/`pactl`/`pw-dump`/`pw-link`); Windows via helper C++ WASAPI (`apps/desktop/native/win-audio-capture/`); macOS = fallback somente vídeo.
- Versão dos pacotes sincronizada a partir de `apps/desktop/package.json` (`npm run version:sync` / `version:check`).

## 2. Mapa do Repositório

- `packages/shared/src/protocol.ts` — protocolo de sinalização: tipos, `PROTOCOL_VERSION`, limites de tamanho, parsers validadores (`parseClientMessage`/`parseServerMessage`), códigos de sala/senha.
- `apps/signaling/src/server.ts` — salas em memória (máx. 7 participantes), relay offer/answer/ICE/`receiver-state` por `streamPeerId`, heartbeat ping/pong, rate-limit por token bucket + tentativas de sala por IP, tetos (`maxRooms`/`maxPeers`/`maxPayload`), senha de sala com hash SHA-256, `GET /healthz`. `src/index.ts` é só o entrypoint + shutdown gracioso (SIGTERM/SIGINT).
- `apps/desktop/src/main/` — processo main Electron: `index.ts` (janela, IPC, display-media), `ipcValidation.ts` (validação de payloads IPC), `navigation.ts` (CSP, guarda de navegação, resolução de fonte sem fallback), `logger.ts` (arquivo rotativo), `updater.ts` (electron-updater), `hardwareAccel.ts`, `audio/` (adapters Linux/Windows/fallback, `captureWatchdog.ts`, parsers).
- `apps/desktop/src/preload/index.ts` — única ponte `contextBridge` (`window.electronAPI`).
- `apps/desktop/src/renderer/src/` — UI React: `App.tsx` (lobby/stage), `hooks/useRoomSession.ts` (sessão de sala/sinalização/WebRTC), `hooks/useUpdateStatus.ts`, `webrtc/` (`signalingClient.ts` com backoff+jitter, `peerManager.ts` com TURN via `VITE_ICE_SERVERS`, recuperação ICE e pausa por receiver via sender), `audio/`, `components/`, `storage/` (histórico/preferências/`localStorage`).
- `scripts/` — `sync-version.mjs`, `generate-release-notes.mjs`. Releases publicados no repo externo `linkzera/salinha-p2p-releases` (ver `apps/desktop/package.json > build.publish`).

## 3. Comandos Oficiais de Validação

Na raiz, nesta ordem (mesma do CI em `.github/workflows/ci.yml`):

```bash
npm run version:check
npm run lint
npm run format:check    # corrige com: npm run format
npm run typecheck
npm run test:coverage   # thresholds por workspace em vitest.config.ts
npm run build
npm test                # sem coverage, mais rápido
```

## 4. Arquitetura, Contratos e Regras de Negócio

- Malha WebRTC simétrica: cada transmissor abre uma conexão outbound por participante; cada receptor uma inbound por transmissor (`streamPeerId` identifica o dono do stream). Mudanças de protocolo exigem limites + parsers nos dois lados e, se breaking, bump de `PROTOCOL_VERSION`.
- Servidor stateless em memória e **instância única**: restart zera salas; clientes reconectam com backoff e reentram (`join-room`) na sala anterior.
- Sinalização nunca deve confiar no cliente: o servidor valida sala/senha/streamPeerId em toda mensagem relayada e trata qualquer exceção do handler sem derrubar o processo.
- Áudio oculto: esconder um tile desabilita tracks locais **e** avisa o transmissor (`receiver-state`) para pausar o sender de vídeo — preservar os dois lados ao mexer em visibilidade.
- Exclusão de eco (Discord/Vesktop/Salinha) centralizada em `audio/excludedApps.ts`; nunca inspecionar títulos de mídia para excluir.
- IPC: payloads validados em `ipcValidation.ts` + sender conferido no main; renderer nunca recebe `ipcRenderer` cru.

## 5. Segurança, Dados Sensíveis e Limites Operacionais

- Renderer: `contextIsolation`, `sandbox: true`, `nodeIntegration: false`, CSP em `renderer/index.html` (manter em sincronia com `navigation.ts`), navegação/window-open negados por padrão.
- Nunca logar senhas de sala, tokens ou SDP completo; diagnóstico copiável (`renderer/src/log.ts`) não inclui senha.
- Servidor público deve rodar atrás de `wss://`; limitar `maxPayload`/rate-limit ao mudar o relay.
- Releases desktop **sem assinatura de código** (`CSC_IDENTITY_AUTO_DISCOVERY=false` no CI) — não remover esse fato da documentação.
- Não commitar `dist/`, `release/`, `.env` (já no `.gitignore`); URL pública padrão entra via `VITE_SIGNALING_URL` (variável do GitHub em releases por tag).

## 6. Infraestrutura de IA do Repositório

- Cada tarefa com edição roda em `git worktree` próprio e é removida ao concluir, sem comandos destrutivos de git.
- Validação proporcional: testes do workspace afetado primeiro; gates completos (seção 3) antes de concluir qualquer mudança em protocolo, signaling, segurança ou build.
- Delegação só com ganho líquido (leitura paralela/revisão); mudanças de médio/alto risco merecem revisão independente do diff contra os critérios de aceitação.

# Contribuindo

## Ambiente

- Node.js **>= 20** (o CI usa Node 24), npm (workspaces).
- Trabalhe em uma branch ou `git worktree` própria por tarefa, nunca direto no checkout compartilhado de outras sessões.

```bash
npm ci
npm run dev:signaling   # terminal 1
npm run dev:desktop     # terminal 2
```

## Antes de abrir o PR

Rode os gates na ordem do CI (todos devem passar):

```bash
npm run version:check   # versões dos pacotes sincronizadas (fonte: apps/desktop)
npm run lint
npm run format:check    # corrija com: npm run format
npm run typecheck
npm run test:coverage   # thresholds de cobertura por workspace
npm run build
```

## Convenções

- **Versão:** a fonte única é `apps/desktop/package.json`. Para bumpar, altere só ela e rode `npm run version:sync`.
- Tipos estritos (`strict: true`); evite `any` e asserts `!` sem necessidade.
- Mudanças de protocolo em `packages/shared/src/protocol.ts`: mantenha limites de tamanho, backward-compat de parsing quando possível e teste os dois lados (cliente/servidor) em `protocol.test.ts`.
- Testes: comportamento observável (RED → GREEN para bugs); mocks apenas em fronteiras (WebSocket, RTCPeerConnection, processos externos de áudio).
- Não enfraqueça testes/lint/coverage para fazer o CI passar; se um teste ficou obsoleto por mudança de requisito, justifique no PR.
- Commits sem `Co-Authored-By` nem menção a IA.

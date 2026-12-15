# Contribuindo

## Ambiente

- Node.js **>= 20** (o CI usa Node 24), npm (workspaces) — apenas para `packages/shared` e `apps/signaling`.
- Rust stable — cliente desktop nativo Windows/Linux (`rust/`).
- Linux: libs de build `libgstreamer1.0-dev`, `libgstreamer-plugins-base1.0-dev`, `libglib2.0-dev`, `libasound2-dev`, `pkg-config`.
- Trabalhe em uma branch ou `git worktree` própria por tarefa, nunca direto no checkout compartilhado de outras sessões.

```bash
npm ci
npm run dev:signaling   # terminal 1
cd rust && cargo run --locked -p salinha-desktop   # terminal 2
```

## Antes de abrir o PR

Rode os gates na ordem do CI (todos devem passar):

```bash
npm run version:check   # versões dos pacotes sincronizadas (fonte: package.json)
npm run lint
npm run format:check    # corrija com: npm run format
npm run typecheck
npm run test:coverage   # thresholds de cobertura por workspace
npm run build

cd rust
cargo fmt --check
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
```

## Convenções

- **Versão:** a fonte única é `package.json` da raiz. Para bumpar, altere só ela e rode `npm run version:sync` (sincroniza `packages/shared`, `apps/signaling`, `rust/Cargo.toml` e `android/version.properties`).
- Tipos estritos (`strict: true`); evite `any` e asserts `!` sem necessidade.
- Mudanças de protocolo em `packages/shared/src/protocol.ts`: mantenha limites de tamanho, backward-compat de parsing quando possível e teste os dois lados (cliente/servidor) em `protocol.test.ts`. O protocolo Rust correspondente fica em `rust/crates/salinha-protocol`.
- Testes: comportamento observável (RED → GREEN para bugs); mocks apenas em fronteiras (WebSocket, RTCPeerConnection, processos externos).
- Commits e PRs sem `Co-Authored-By` nem menção a IA.
- Nunca commite `dist/`, `release/`, `release-linux/`, `rust/target/`, `.env` ou keystores.

# Contribuindo

## Ambientes de desenvolvimento

O projeto tem três frentes: sinalização TypeScript (`apps/signaling` e `packages/shared`), desktop/servidor Rust (`rust/`) e cliente Android (`android/`). Trabalhe em uma branch ou `git worktree` própria por tarefa.

### TypeScript

Requisitos: Node.js >= 20 e npm.

```bash
npm ci
npm run dev:signaling
```

### Rust

Requisitos: Rust stable e Cargo. O build Linux precisa das dependências de sistema listadas em `.github/workflows/ci-rust.yml` (GStreamer, GLib, ALSA e `pkg-config`).

```bash
cd rust
cargo fmt --check
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
```

Para rodar o desktop: `cargo run --locked -p salinha-desktop` (em `rust/`). Iteração local mais rápida com perfil intermediário: `cargo build --profile dev-release --locked -p salinha-desktop` (mesmo strip do release, sem LTO). Pacotes Linux, após `cargo build --release --locked -p salinha-desktop`: `scripts/package-linux.sh --all` (AppImage e `.deb`) e `scripts/package-flatpak.sh` (requer `flatpak-builder`). No Linux, instale `mold` e use `export RUSTFLAGS='-C link-arg=-fuse-ld=mold'` para links mais rápidos (o CI Linux define isso no workflow; o build Docker do signaling não usa mold).

### Android

Requisitos: Java 17, Android SDK platform 35/build-tools 35.0.0 e Gradle 8.11.1.

```bash
cd android
gradle testDebugUnitTest lintDebug assembleRelease --no-daemon
```

## Antes de abrir o PR

Rode os gates relevantes para os arquivos alterados. Para o workspace TypeScript, siga a ordem do CI:

```bash
npm run version:check
npm run lint
npm run format:check
npm run typecheck
npm run test:coverage
npm run build

cd rust
cargo fmt --check
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
```

Para alterações Rust, execute também os três comandos Cargo acima. Para Android, execute `gradle testDebugUnitTest lintDebug assembleRelease --no-daemon` em `android/`. O CI executa esses gates em workflows separados.

## Convenções

- **Versões**: a fonte única é `package.json`; execute `npm run version:sync` para propagar a versão aos pacotes npm, `rust/Cargo.toml`, pacotes `salinha-*` em `rust/Cargo.lock` e `android/version.properties`. `npm run version:check` verifica a sincronização e falha se o lock divergir ou não tiver pacotes `salinha-*`.
- Tipos TypeScript estritos; evite `any` e asserts `!` sem necessidade.
- Mudanças de protocolo devem manter compatibilidade e limites de tamanho e atualizar os consumidores TS, Rust e Android quando aplicável.
- Teste comportamento observável; para bugs, reproduza o problema antes da correção quando viável. Use mocks apenas nas fronteiras externas.
- Não enfraqueça testes, lint ou cobertura para fazer o CI passar; justifique no PR se um teste ficou obsoleto por mudança de requisito.
- Commits sem `Co-Authored-By` nem menção a IA.
- Nunca commite `dist/`, `release/`, `release-linux/`, `rust/target/`, `.env` ou keystores.

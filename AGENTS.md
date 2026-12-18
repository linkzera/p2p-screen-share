# AGENTS.md

> Contexto deste repositório que não fica evidente no código. Regras que não podem ser quebradas devem morar em deny rules, hooks, sandbox ou CI; as frases abaixo orientam o modelo, o classificador e sessões que não carregam `.claude/settings.json`.

## Verificação
- Comando principal (workspace TS, raiz): `npm run version:check && npm run lint && npm run format:check && npm run typecheck && npm run test:coverage && npm run build` *(documentado, não executado)*. Inclua a saída real ao concluir.
- Checks adicionais (Rust, em `rust/`): `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked` e `cargo test --workspace --locked` *(documentado, não executado)*. Interop TURN manual contra coturn (`#[ignore]`): `cargo test -p salinha-rtc --test turn_coturn -- --ignored --nocapture` *(documentado, não executado)*.
- Checks adicionais (Android, em `android/`): `gradle testDebugUnitTest lintDebug assembleRelease --no-daemon` *(documentado, não executado)*. O CI também valida que `JniZero`, `PeerConnectionFactory`, `MainActivity` e `RoomViewModel` sobrevivem ao R8 nos `.dex` do APK release.
- Checks adicionais (container / pacotes Linux): `docker build -t salinha-signaling .`, `bash scripts/package-linux.sh --all --out release-linux` e `bash scripts/package-flatpak.sh --out release-linux` *(documentado, não executado)*.
- Se um teste ou check parecer incorreto, ou se faltar acesso a algo necessário, pare e reporte o bloqueio em vez de contornar o check.

## Contexto não óbvio
- Existem três implementações do mesmo protocolo de sinalização (`PROTOCOL_VERSION = 1`): `rust/crates/salinha-signaling` (canônico para produção/Docker), `apps/signaling` (dev local) e `apps/signaling-worker` (Cloudflare Worker + Durable Object). Mudanças de protocolo, limites ou regras de segurança precisam manter paridade e testes correspondentes.
- A versão é sincronizada entre `package.json`, `packages/shared/package.json`, `apps/signaling/package.json`, `apps/web/package.json`, `rust/Cargo.toml`, `rust/Cargo.lock` (`salinha-*`) e `android/version.properties`; ao alterar versão, use `npm run version:sync` e confirme com `npm run version:check`.
- Releases oficiais são publicados no repositório externo `linkzera/salinha-p2p-releases` por `.github/workflows/release.yml` (disparado por tags `v*`, exigindo tag igual à versão de `package.json`) e `.github/workflows/release-android.yml`.
- Em `ci-rust.yml`, `cargo test` e `cargo clippy` rodam em Windows e Linux (com dependências de sistema GStreamer/GLib/ALSA no Linux); mudanças em `salinha-desktop` ou `salinha-media` precisam preservar compilação nas duas plataformas.

## Limites e o que não pode ser desfeito
- Não leia nem exponha `.env`, `.env.local`, `android/local.properties`, `*.jks`, `*.keystore` nem conteúdos locais de `.wrangler/`, porque o que entra na conversa não pode ser removido.
- Não altere workflows de `.github/workflows/`, `.agents/hooks/`, `opencode.jsonc` nem enfraqueça testes ou checks de R8/lint/typecheck para fazer uma verificação passar.
- Não execute `git commit`, `git push`, criação/push de tags `v*` (dispara release público), `wrangler deploy`, `wrangler secret put` nem comandos Git destrutivos (`reset --hard`, `clean -f`, `checkout -- .`, force push) sem pedido explícito.

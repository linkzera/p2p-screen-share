# Salinha P2P

Aplicativo de código aberto para compartilhar tela e áudio em salas ponto a ponto usando WebRTC. O projeto inclui clientes nativos para desktop e Android, além de servidores de sinalização em TypeScript e Rust.

## Arquitetura

- `rust/crates/salinha-desktop`: cliente desktop nativo Rust para Windows e Linux, com interface egui, captura de tela/janela e mídia WebRTC. No Linux, a captura usa PipeWire; no Windows, usa Windows Graphics Capture e WASAPI. O executável Windows é portátil e não tem assinatura de código.
- `android/`: aplicativo Android nativo (Kotlin/Compose), para assistir e transmitir usando captura de tela do Android. O APK oficial é publicado separadamente nas releases.
- `rust/crates/salinha-signaling`: servidor WebSocket Rust, usado pelo `Dockerfile`.
- `apps/signaling` e `packages/shared`: servidor de sinalização TypeScript e protocolo/validadores compartilhados.
- `rust/crates/salinha-protocol` e `rust/crates/salinha-rtc`: protocolo e conexões WebRTC usados pelo cliente Rust.

O servidor de sinalização encaminha mensagens para estabelecer as conexões. A mídia é transmitida diretamente entre participantes via WebRTC sempre que a rede permite. As salas ficam em memória no servidor e são apagadas quando ele reinicia.

## Requisitos de desenvolvimento

- Node.js >= 20 e npm para o workspace TypeScript (CI usa Node 24).
- Rust stable e Cargo para o cliente e servidor Rust. O build Linux precisa das bibliotecas de desenvolvimento GStreamer, GLib e ALSA, além de `pkg-config`; consulte `.github/workflows/ci-rust.yml`.
- Java 17, Android SDK (platform 35/build-tools 35.0.0) e Gradle 8.11.1 para Android; consulte `.github/workflows/ci-android.yml`.
- Para áudio de desktop Linux, PipeWire/PulseAudio e ferramentas do host (`pw-record`, `pw-dump`, `pw-link`, `pactl` e, quando aplicável, `parecord`). Sem suporte/ferramentas de captura de áudio, use vídeo sem áudio.

## Papéis dos servidores de sinalização

O servidor Rust (`rust/crates/salinha-signaling`) é a implementação canônica para deploy e produção; o `Dockerfile` compila esse crate. `apps/signaling` (TypeScript) permanece como servidor de desenvolvimento local (`npm run dev:signaling`). Os dois implementam o mesmo protocolo e mantêm limites e regras de segurança equivalentes; mudanças nesses contratos devem ser acompanhadas por testes nos dois servidores. A CI Rust também roda quando o `Dockerfile` muda.

## Sinalização TypeScript

Na raiz do repositório:

```bash
npm ci
npm run dev:signaling
```

O servidor escuta em `0.0.0.0:8787` por padrão (`HOST` e `PORT` podem alterar isso). Para validar o workspace:

```bash
npm run lint
npm run typecheck
npm test
npm run build
```

## Desktop e servidor Rust

Na raiz do workspace Cargo:

```bash
cd rust
cargo run --release -p salinha-desktop
cargo run --release -p salinha-signaling
```

Para compilar e testar todos os crates (inclui protocolo, mídia, RTC, desktop e sinalização):

```bash
cd rust
cargo fmt --check
cargo clippy --workspace --all-targets --locked
cargo test --workspace --locked
```

O cliente desktop Rust é distribuído para Windows e Linux. As dependências de captura e áudio variam por sistema operacional; o CI compila/testa no Windows e valida também no Linux. O Linux usa PipeWire para captura de tela e PipeWire/PulseAudio para áudio.

## Android

Com Java 17, Android SDK configurado e Gradle 8.11.1 disponível:

```bash
cd android
gradle testDebugUnitTest lintDebug assembleRelease --no-daemon
```

O app exige Android 8.0 (API 26) ou superior e o APK release padrão é direcionado a `arm64-v8a`. Para definir o servidor e ICE/TURN padrão do build, configure `VITE_SIGNALING_URL` e opcionalmente `VITE_ICE_SERVERS` no ambiente antes de executar o Gradle. O modo debug usa `ws://10.0.2.2:8787` por padrão no emulador. O cliente Android oferece os fluxos móveis próprios e não substitui todos os recursos do desktop.

## Servidor Rust em Docker

O `Dockerfile` compila `salinha-signaling` e executa como usuário sem privilégios:

```bash
docker build -t salinha-signaling .
docker run --rm -p 8787:8787 salinha-signaling
```

O servidor aceita `HOST` e `PORT` (padrões `0.0.0.0` e `8787`), registra logs via `RUST_LOG` e expõe `GET /healthz`. Em produção, coloque-o atrás de TLS e use `wss://` para os clientes.

## Configuração de rede

- `VITE_SIGNALING_URL`: URL padrão do servidor, incorporada nos builds desktop e Android. Builds de release publicados exigem que esteja configurada.
- `VITE_ICE_SERVERS`: JSON opcional de servidores ICE/TURN, também incorporado no build. Sem TURN, redes com NAT simétrico/CGNAT podem impedir a conexão P2P.
- `SALINHA_SIGNALING_URL` e `SALINHA_ICE_SERVERS`: overrides em runtime para o cliente desktop Rust.
- `HOST` e `PORT`: endereço e porta do servidor de sinalização.
- `TRUST_PROXY=1`: use somente quando houver um reverse proxy confiável que defina `X-Forwarded-For`.

## Segurança e privacidade

Prefira `wss://` em redes não confiáveis: com `ws://`, nomes e sinalização trafegam sem criptografia de transporte. A sinalização inclui metadados e candidatos ICE (que podem revelar endereços IP). A mídia usa WebRTC DTLS-SRTP entre participantes; TURN pode retransmitir mídia quando necessário. Senha de sala é opcional e não substitui compartilhar o código somente com pessoas autorizadas.

Os executáveis desktop atuais não têm assinatura de código. Baixe clientes apenas das [releases oficiais](https://github.com/linkzera/salinha-p2p-releases/releases). Consulte [`SECURITY.md`](SECURITY.md) para reportar vulnerabilidades e [`CONTRIBUTING.md`](CONTRIBUTING.md) para desenvolvimento.

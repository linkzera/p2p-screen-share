# Salinha P2P

Aplicativo de código aberto para compartilhar tela e áudio em salas ponto a ponto usando WebRTC. O projeto inclui clientes nativos para desktop e Android, além de servidores de sinalização em TypeScript e Rust.

## Arquitetura

- `rust/crates/salinha-desktop`: cliente desktop nativo Rust para Windows e Linux, com interface egui, captura de tela/janela e mídia WebRTC. No Linux, a captura de tela usa o XDG Desktop Portal ScreenCast + PipeWire (GStreamer); no Windows, usa Windows Graphics Capture e WASAPI. O executável Windows é portátil e não tem assinatura de código.
- `android/`: aplicativo Android nativo (Kotlin/Compose), para assistir e transmitir usando captura de tela do Android. O APK oficial é publicado separadamente nas releases.
- `rust/crates/salinha-signaling`: servidor WebSocket Rust, usado pelo `Dockerfile`.
- `apps/signaling` e `packages/shared`: servidor de sinalização TypeScript e protocolo/validadores compartilhados.
- `rust/crates/salinha-protocol` e `rust/crates/salinha-rtc`: protocolo e conexões WebRTC usados pelo cliente Rust.

O servidor de sinalização encaminha mensagens para estabelecer as conexões. A mídia é transmitida diretamente entre participantes via WebRTC sempre que a rede permite. As salas ficam em memória no servidor e são apagadas quando ele reinicia.

## Download e instalação

Os artefatos ficam em [linkzera/salinha-p2p-releases](https://github.com/linkzera/salinha-p2p-releases/releases/latest). Todos os executáveis são **sem assinatura de código**.

### Linux

O release publica três formatos: **AppImage**, **.deb** e **Flatpak** (x86_64).

Dependências de runtime (instale as equivalentes da sua distro):

- `xdg-desktop-portal` com backend da sessão (GTK/KDE/Hyprland) para o diálogo de captura de tela.
- PipeWire e o plugin GStreamer `pipewiresrc` (`gstreamer1.0-pipewire` no Debian/Ubuntu; `gst-plugin-pipewire` no Fedora/Arch) + `gstreamer1.0-plugins-base`.
- Bibliotecas gráficas/áudio do cliente (o `.deb` declara as dependências automaticamente).

**AppImage (portátil, com atualização automática ao fechar):**

```bash
curl -LO https://github.com/linkzera/salinha-p2p-releases/releases/latest/download/Salinha-P2P-0.8.6-linux-x86_64.AppImage
chmod +x Salinha-P2P-0.8.6-linux-x86_64.AppImage
./Salinha-P2P-0.8.6-linux-x86_64.AppImage
```

O AppImage não embute bibliotecas do sistema e é compilado no Ubuntu 24.04 (glibc 2.39): em distros mais antigas (ex.: Debian 12, Ubuntu 22.04) use o Flatpak. Se o sistema não tiver FUSE, rode com `--appimage-extract-and-run`. O AppImage se atualiza sozinho quando iniciado pelo próprio runtime (variável `APPIMAGE` definida); em outros formatos o app mostra o aviso e o link para baixar o pacote novo.

**Debian/Ubuntu (.deb):**

```bash
sudo apt install ./Salinha-P2P-0.8.6-linux-amd64.deb
salinha-p2p
```

Atualize baixando o `.deb` mais recente (o app não sobrescreve arquivos do sistema).

**Flatpak:**

```bash
flatpak install --user ./Salinha-P2P-0.8.6-linux-x86_64.flatpak
flatpak run com.salinha.p2p
```

O bundle usa o runtime `org.freedesktop.Platform//25.08` do Flathub. Atualize com um bundle novo.

### Windows

Use o executável portátil único `Salinha-P2P-<versão>-windows-x86_64.exe` do release (sem assinatura de código; o SmartScreen pode pedir confirmação). O cliente Rust verifica atualizações e baixa/substitui o executável ao fechar.

### Android

Baixe o APK `Salinha-P2P-<versão>-android-arm64.apk` do release.

## Requisitos de desenvolvimento

- Node.js >= 20 e npm para o workspace TypeScript (CI usa Node 24).
- Rust stable e Cargo para o cliente e servidor Rust. O build Linux precisa das bibliotecas de desenvolvimento GStreamer, GLib e ALSA, além de `pkg-config`; consulte `.github/workflows/ci-rust.yml`.
- Java 17, Android SDK (platform 35/build-tools 35.0.0) e Gradle 8.11.1 para Android; consulte `.github/workflows/ci-android.yml`.
- Para captura de tela e áudio no Linux: `xdg-desktop-portal` (com backend da sessão), PipeWire e o plugin GStreamer `pipewiresrc` (`gstreamer1.0-pipewire`), além das ferramentas de áudio PipeWire (`pw-record`, `pw-dump`, `pw-link`) ou PulseAudio (`parecord`, `pactl`) para captura do sistema e por aplicativo com exclusão de eco.
- Para gerar pacotes Linux: `appimagetool`, `dpkg-deb`, `desktop-file-validate` e, para Flatpak, `flatpak-builder` com o runtime `org.freedesktop.Platform//25.08`.

## Papéis dos servidores de sinalização

O servidor Rust (`rust/crates/salinha-signaling`) é a implementação canônica para deploy e produção; o `Dockerfile` compila esse crate. `apps/signaling` (TypeScript) permanece como servidor de desenvolvimento local (`npm run dev:signaling`). Os dois implementam o mesmo protocolo e mantêm limites e regras de segurança equivalentes; mudanças nesses contratos devem ser acompanhadas por testes nos dois servidores. A CI Rust também roda quando o `Dockerfile` muda.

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

O cliente desktop Rust é distribuído para Windows e Linux. As dependências de captura e áudio variam por sistema operacional; o CI compila/testa no Windows e valida também no Linux. O Linux usa o portal ScreenCast + PipeWire para captura de tela e PipeWire (`pw-record`/`pw-dump`/`pw-link`) ou PulseAudio (`parecord`/`pactl`) para captura de áudio do sistema e por aplicativo com exclusão de eco.

### Pacotes Linux

```bash
cd rust
VITE_SIGNALING_URL=wss://seu-app.onrender.com cargo build --release --locked -p salinha-desktop
cd ..
bash scripts/package-linux.sh --all --out release-linux
bash scripts/package-flatpak.sh --out release-linux
```

Os artefatos ficam em `release-linux/` (`Salinha-P2P-<versão>-linux-x86_64.AppImage`, `...-linux-amd64.deb` e `...-linux-x86_64.flatpak`). O workflow de release executa esses passos no job Linux e anexa os pacotes, junto de `SHA256SUMS`, ao rascunho da release.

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

O servidor aceita `HOST` e `PORT` (padrões `0.0.0.0` e `8787`), registra logs via `RUST_LOG` e expõe `GET /healthz` e `GET /api/ice-servers` (lista ICE/TURN para clientes). Em produção, coloque-o atrás de TLS e use `wss://` para os clientes.

## Assistir pelo navegador (viewer web)

`apps/web` é um viewer **somente leitura**: abre no navegador, entra com o código da sala e assiste a quem transmite pelo app desktop/Android (mídia WebRTC P2P direta; a página é estática). Hospedagem sugerida: [Cloudflare Pages](https://developers.cloudflare.com/pages/) (build `npm ci && npm run build:web`, saída `apps/web/dist`, env `VITE_SIGNALING_URL=wss://...`) servindo espectadores, e o `salinha-signaling` em container de **1 instância** (blueprint `render.yaml` na raiz ou Fly.io) como ponto de encontro — o link de convite aceita `?room=&signaling=&name=`. Passo a passo, limites dos planos free e o caminho futuro para o Cloudflare Realtime (SFU/TURN) estão em [`apps/web/README.md`](apps/web/README.md).

## Configuração de rede

- `VITE_SIGNALING_URL`: URL padrão do servidor, incorporada nos builds desktop e Android. Builds de release publicados exigem que esteja configurada.
- `VITE_ICE_SERVERS` / `SALINHA_ICE_SERVERS`: override opcional de ICE/TURN (JSON). Quando definido, os clientes usam essa lista em vez de buscar no servidor de sinalização. Releases públicos podem omitir TURN embutido e depender de `GET /api/ice-servers`.
- Clientes desktop/Android buscam ICE em tempo de execução em `GET /api/ice-servers` no mesmo host da URL de sinalização (`ws://` → `http://`, `wss://` → `https://`), com cache local e fallback para STUN público se a requisição falhar.
- `HOST` e `PORT`: endereço e porta do servidor de sinalização.
- `TRUST_PROXY=1`: use somente quando houver um reverse proxy confiável que defina `X-Forwarded-For`.

### ICE/TURN no servidor de sinalização (Render / Docker)

Configure **apenas no servidor** (nunca em builds públicos):

| Variável             | Uso                                                                                                                                                      |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `METERED_APP_NAME`   | Subdomínio Metered (ex.: `mla2` em `https://mla2.metered.live`).                                                                                         |
| `METERED_SECRET_KEY` | Secret key da conta Metered. Com `METERED_APP_NAME`, o servidor cria credenciais expirando em 48h e renova a cada 24h, depois expõe ICE via API Metered. |
| `METERED_API_KEY`    | Alternativa: API key de credencial já criada no Metered (`GET .../turn/credentials?apiKey=...`).                                                         |
| `ICE_SERVERS_JSON`   | Fallback estático: JSON de servidores ICE (útil em dev ou quando não usa Metered).                                                                       |

Sem nenhuma das variáveis acima, `/api/ice-servers` devolve somente STUN público (`stun.l.google.com`, `stun.cloudflare.com`).

## Segurança e privacidade

Prefira `wss://` em redes não confiáveis: com `ws://`, nomes e sinalização trafegam sem criptografia de transporte. A sinalização inclui metadados e candidatos ICE (que podem revelar endereços IP). A mídia usa WebRTC DTLS-SRTP entre participantes; TURN pode retransmitir mídia quando necessário. Senha de sala é opcional e não substitui compartilhar o código somente com pessoas autorizadas.

Os executáveis desktop atuais não têm assinatura de código. Baixe clientes apenas das [releases oficiais](https://github.com/linkzera/salinha-p2p-releases/releases). Consulte [`SECURITY.md`](SECURITY.md) para reportar vulnerabilidades e [`CONTRIBUTING.md`](CONTRIBUTING.md) para desenvolvimento.

## Troubleshooting Linux

**AppImage não inicia ou atualização automática não aparece.** Confirme que o AppImage foi iniciado pelo próprio arquivo executável (não extraído), que a pasta onde ele está é gravável (a atualização é preparada ao lado do arquivo) e use “Copiar diagnóstico” na tela inicial para anexar os logs recentes ao reportar o problema. Em `.deb`/Flatpak a atualização é manual pelo pacote novo.

**Seletor sem fontes ou captura falha.** Sem o `xdg-desktop-portal` (e um backend da sessão), a captura falha ao abrir o diálogo do sistema.

**Windows SmartScreen.** O executável não é assinado; clique em “Mais informações → Executar assim mesmo”.

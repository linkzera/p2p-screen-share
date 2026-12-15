# Salinha P2P — Transmissão de Tela

Aplicativo desktop P2P (WebRTC) com seleção de tela/janela, áudio do sistema inteiro ou áudio isolado por aplicativo. O cliente desktop é nativo em **Rust** (`eframe`/`egui` + `str0m`) para **Windows e Linux**; o antigo Electron foi removido do repositório.

## Estrutura

- `packages/shared`: protocolo e validadores de sinalização WebRTC.
- `apps/signaling`: servidor WebSocket leve para pareamento de salas multi-transmissão (até 7 participantes simultâneos, onde qualquer participante pode transmitir e assistir aos demais com controle de volume individual).
- `rust/crates/salinha-desktop`: cliente desktop nativo (Windows e Linux) com lobby/histórico, seletor de fontes, multi-stream, volume/mudo por peer, ocultar tile via `receiver-state`, PiP/fullscreen, diagnóstico e updater.
- `rust/crates/salinha-media`: captura de tela e áudio, codecs H.264/Opus. No Windows usa Windows Graphics Capture e WASAPI; no Linux usa XDG Desktop Portal ScreenCast + PipeWire (GStreamer) para captura de tela.
- `rust/crates/salinha-rtc`: WebRTC/ICE/STUN/TURN e sinalização.
- `rust/crates/salinha-signaling`: servidor de sinalização equivalente em Rust, usado pelo `Dockerfile`.
- `android/`: cliente Android.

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
curl -LO https://github.com/linkzera/salinha-p2p-releases/releases/latest/download/Salinha-P2P-0.8.5-linux-x86_64.AppImage
chmod +x Salinha-P2P-0.8.5-linux-x86_64.AppImage
./Salinha-P2P-0.8.5-linux-x86_64.AppImage
```

Se o sistema não tiver FUSE, rode com `--appimage-extract-and-run`. O AppImage se atualiza sozinho quando iniciado pelo próprio runtime (variável `APPIMAGE` definida); em outros formatos o app mostra o aviso e o link para baixar o pacote novo.

**Debian/Ubuntu (.deb):**

```bash
sudo apt install ./Salinha-P2P-0.8.5-linux-amd64.deb
salinha-p2p
```

Atualize baixando o `.deb` mais recente (o app não sobrescreve arquivos do sistema).

**Flatpak:**

```bash
flatpak install --user ./Salinha-P2P-0.8.5-linux-x86_64.flatpak
flatpak run com.salinha.p2p
```

O bundle usa o runtime `org.freedesktop.Platform//24.08` do Flathub. Atualize com um bundle novo.

### Windows

Use o executável portátil único `Salinha-P2P-<versão>-windows-x86_64.exe` do release (sem assinatura de código; o SmartScreen pode pedir confirmação). O cliente Rust verifica atualizações e baixa/substitui o executável ao fechar.

### Android

Baixe o APK `Salinha-P2P-<versão>-android-arm64.apk` do release.

## Como rodar (desenvolvimento)

1. Instale as dependências Node na raiz:

   ```bash
   npm install
   ```

2. Em um terminal, inicie o servidor de sinalização:

   ```bash
   npm run dev:signaling
   ```

   Por padrão escuta em `ws://0.0.0.0:8787`.

3. Em outro terminal, rode o cliente desktop Rust (requer Linux com as libs GStreamer/ALSA ou Windows):

   ```bash
   cd rust
   cargo run --locked -p salinha-desktop
   ```

Para embutir a URL pública no build, defina `VITE_SIGNALING_URL` (e opcionalmente `VITE_ICE_SERVERS`) ao compilar:

```bash
cd rust
VITE_SIGNALING_URL=wss://seu-app.onrender.com \
VITE_ICE_SERVERS='[{"urls":"turn:turn.exemplo.com:3478","username":"u","credential":"s"}]' \
cargo build --release --locked -p salinha-desktop
```

## Notas sobre Áudio por Sistema Operacional

- **Windows**: captura nativa WASAPI com **áudio do sistema inteiro** e **áudio isolado por aplicativo**, com exclusão automática de eco (Discord/Vesktop/Salinha).
- **Linux**: a captura de tela é nativa via portal XDG + PipeWire. O cliente já reproduz o áudio remoto com volume/mudo por participante; o envio de áudio do sistema e por aplicativo no Linux ainda não está disponível (acompanhado em SAL-17) e a opção correspondente fica desabilitada no seletor.
- **Android**: app mobile com os fluxos de sala/transmissão definidos em `android/`.

## Scripts

- `npm test` — testes unitários/de integração (`vitest`) em `packages/shared` e `apps/signaling`.
- `npm run test:coverage` — testes com relatório e thresholds de cobertura.
- `npm run typecheck` — tipos TypeScript dos workspaces Node.
- `npm run lint` — ESLint (raiz).
- `npm run format` / `npm run format:check` — Prettier (escrita / verificação).
- `npm run version:check` — falha se as versões dos pacotes saírem de sincronia (fonte: `package.json`; sincronize com `npm run version:sync`).
- `npm run build` — compila `shared` e `signaling`.
- `npm run gc:rust` — limpa `rust/target` quando cresce demais.

Rust (em `rust/`): `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked`, `cargo test --workspace --locked`.

Empacotamento Linux (após `cargo build --release --locked -p salinha-desktop`):

```bash
bash scripts/package-linux.sh --all --out release-linux   # AppImage + .deb (requer dpkg-deb)
bash scripts/package-flatpak.sh --out release-linux       # Flatpak (requer flatpak-builder e runtime 24.08)
```

Os workflows `.github/workflows/ci.yml`, `ci-rust.yml` e `release.yml` rodam os gates e geram os artefatos de release.

## Segurança e privacidade

- Salas podem ter **senha opcional**: defina-a ao criar a sala; quem entra precisa informar a mesma senha. Compartilhe código + senha só com quem deve assistir.
- Prefira servidor **`wss://`** — com `ws://` remoto, nomes e sinalização trafegam em claro (o app avisa na tela inicial).
- A mídia é WebRTC p2p; o servidor de sinalização em memória não grava nada em disco (reiniciar o servidor zera as salas) e existe um endpoint `GET /healthz`.
- Releases **não assinadas**: Windows/Linux podem exibir avisos de segurança na primeira execução.
- Veja [`SECURITY.md`](SECURITY.md) para reportar vulnerabilidades e [`CONTRIBUTING.md`](CONTRIBUTING.md) para desenvolver.

## Variáveis de ambiente

| Variável                     | Onde                       | Efeito                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ---------------------------- | -------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `VITE_SIGNALING_URL`         | build (desktop/Android)    | URL `wss://`/`ws://` padrão do servidor embutida no executável. Releases por tag falham se ela estiver vazia.                                                                                                                                                                                                                                                                                                                    |
| `SALINHA_SIGNALING_URL`      | runtime (desktop)          | Sobrescreve a URL padrão de sinalização no cliente Rust.                                                                                                                                                                                                                                                                                                                                                                         |
| `VITE_ICE_SERVERS`           | build (desktop/Android)    | JSON de ICE servers, ex.: `[{"urls":"turn:turn.exemplo.com:3478","username":"u","credential":"s"}]`. Sem ela, só STUN público (falha atrás de NAT simétrico/CGNAT). O cliente Rust aceita `turn:` UDP/IPv4 e `turns:` TLS/TCP (IPv4+IPv6), com MD5/HMAC-SHA1 ou MESSAGE-INTEGRITY-SHA256 negociado via `PASSWORD-ALGORITHMS` (RFC 8489), sem downgrade. Os candidatos ICE do cliente Rust são dual-stack (host/srflx IPv4+IPv6). |
| `SALINHA_ICE_SERVERS`        | runtime (desktop)          | Sobrescreve a lista de ICE servers embutida no build.                                                                                                                                                                                                                                                                                                                                                                            |
| `PORT` / `HOST`              | signaling                  | Porta/host de escuta (padrão `8787` / `0.0.0.0`).                                                                                                                                                                                                                                                                                                                                                                                |
| `TRUST_PROXY=1`              | signaling                  | Atrás de reverse proxy confiável (Render/Fly), usa o `X-Forwarded-For` para os limites por IP. Sem isso, todos os clientes atrás do proxy compartilham o IP do proxy nos limites. Nunca ative sem proxy de confiança na frente.                                                                                                                                                                                                  |
| `SALINHA_DISABLE_HW_ACCEL=1` | runtime (desktop, Windows) | Desativa a aceleração de hardware de vídeo (Media Foundation) e usa OpenH264.                                                                                                                                                                                                                                                                                                                                                    |
| `RUST_LOG`                   | runtime (Rust)             | Nível de log do cliente/servidor Rust (padrão `info`).                                                                                                                                                                                                                                                                                                                                                                           |

## Troubleshooting

**O diálogo de captura de tela não abre no Linux.** Verifique se `xdg-desktop-portal` e um backend (GTK/KDE/Hyprland) estão rodando na sessão, e se o plugin GStreamer `pipewiresrc` está instalado:

```bash
gst-inspect-1.0 pipewiresrc
systemctl --user status xdg-desktop-portal
```

Sem o portal, o seletor mostra apenas a fonte "Tela ou Janela (Portal do Sistema)" e a captura falha ao abrir o diálogo.

**Participante entra na sala mas o vídeo nunca conecta.** É o caso clássico de NAT simétrico/CGNAT: sem um servidor TURN, o WebRTC não tem como atravessar. Suba um TURN (ex.: coturn), defina `VITE_ICE_SERVERS` no build (ou `SALINHA_ICE_SERVERS` em runtime) e confirme que as portas UDP do TURN estão liberadas no firewall. Os dois lados precisam do mesmo TURN para conexão direta.

**“Senha da sala inválida ou ausente”.** A sala foi criada com senha; informe exatamente a mesma no campo “Senha da sala” ao entrar. Senhas não são salvas no histórico local.

**Sala sumiu após reiniciar o servidor.** As salas vivem apenas em memória: reiniciar o servidor as zera. Clientes que caíram voltam à sala automaticamente por até 10 tentativas de reconexão (~2 min); depois disso o app volta ao lobby com um aviso e só reentra se você pedir. Um código encerrado com **Sair da sala** (último participante) fica bloqueado por 10 minutos antes de poder ser recriado (`ROOM_ENDED`).

**AppImage não inicia ou atualização automática não aparece.** Confirme que o AppImage foi iniciado pelo próprio arquivo executável (não extraído), que a pasta onde ele está é gravável (a atualização é preparada ao lado do arquivo) e use “Copiar diagnóstico” na tela inicial para anexar os logs recentes ao reportar o problema. Em `.deb`/Flatpak a atualização é manual pelo pacote novo.

**Windows SmartScreen.** O executável não é assinado; clique em “Mais informações → Executar assim mesmo”.

## Distribuição e Deploy

### 1. Subir o servidor de sinalização (Docker)

Você pode publicar a raiz deste repositório no **Render**, **Fly.io** ou **Railway** usando o `Dockerfile` incluído:

```bash
docker build -t salinha-signaling .
docker run -p 8787:8787 salinha-signaling
```

Após o deploy, copie a URL WebSocket pública (ex.: `wss://seu-app.onrender.com`).

### 2. Gerar os artefatos com a URL padrão já preenchida

```bash
cd rust
VITE_SIGNALING_URL=wss://seu-app.onrender.com cargo build --release --locked -p salinha-desktop
cd ..
bash scripts/package-linux.sh --all --out release-linux
bash scripts/package-flatpak.sh --out release-linux
```

Os artefatos Linux ficam em `release-linux/` (`Salinha-P2P-<versão>-linux-x86_64.AppImage`, `...-linux-amd64.deb` e `...-linux-x86_64.flatpak`). O workflow de release executa esses passos no job Linux e anexa os três pacotes ao rascunho da release.

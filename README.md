# Salinha P2P — Transmissão de Tela

Aplicativo desktop P2P (WebRTC) com seleção de tela/janela, áudio do sistema inteiro ou áudio isolado por aplicativo (no Linux via PipeWire).

## Estrutura

- `packages/shared`: protocolo e validadores de sinalização WebRTC.
- `apps/signaling`: servidor WebSocket leve para pareamento de salas multi-transmissão (até 7 participantes simultâneos, onde qualquer participante pode transmitir e assistir aos demais com controle de volume individual).
- `apps/desktop`: app Electron + React + Vite com captura de vídeo (`desktopCapturer`) e áudio (`pactl`/`parecord` + `AudioWorklet` no Linux).

## Como rodar

1. Instale as dependências na raiz:
   ```bash
   npm install
   ```

2. Em um terminal, inicie o servidor de sinalização:
   ```bash
   npm run dev:signaling
   ```
   Por padrão escuta em `ws://0.0.0.0:8787`.

3. Em outro terminal, inicie o aplicativo desktop:
   ```bash
   npm run dev:desktop
   ```

## Notas sobre Áudio por Sistema Operacional

- **Linux (PipeWire / PulseAudio)**: suporta **áudio do sistema inteiro** (`<default-sink>.monitor`) e **áudio isolado por aplicativo** (`parecord --monitor-stream <index>` listado via `pactl --format=json list sink-inputs`).
- **Windows (10 build 19041+ / 11)**: suporta **áudio isolado por janela/aplicativo** e **áudio do sistema** (excluindo o próprio app para evitar eco) via WASAPI Process Loopback (`win-audio-capture.exe`), com fallback automático para `display-media` em builds anteriores.
- **macOS**: fallback multiplataforma (`none`); isolamento por aplicativo não é habilitado no adaptador atual.

## Scripts

- `npm test` — executa testes unitários e de integração (`vitest`).
- `npm run typecheck` — verifica tipos TypeScript em todos os workspaces.
- `npm run build` — compila `shared`, `signaling` e `desktop`.
- `npm run dist:linux` — gera o `.AppImage` em `apps/desktop/release/`.
- `npm run dist:win` — gera o instalador `.exe` (NSIS) e executável portátil em `apps/desktop/release/`.

## Distribuição e Deploy

### 1. Subir o servidor de sinalização (Docker)

Você pode publicar a raiz deste repositório no **Render**, **Fly.io** ou **Railway** usando o `Dockerfile` incluído:

```bash
docker build -t salinha-signaling .
docker run -p 8787:8787 salinha-signaling
```

Após o deploy, copie a URL WebSocket pública (ex.: `wss://seu-app.onrender.com`).

### 2. Gerar o executável com a URL padrão já preenchida

Defina `VITE_SIGNALING_URL` antes de empacotar para que seus amigos não precisem digitar o endereço do servidor:

```bash
VITE_SIGNALING_URL=wss://seu-app.onrender.com npm run dist:linux
# ou para Windows:
VITE_SIGNALING_URL=wss://seu-app.onrender.com npm run dist:win
```

Os arquivos prontos ficarão em `apps/desktop/release/`.

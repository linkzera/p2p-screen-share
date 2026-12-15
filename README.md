# Salinha P2P — Transmissão de Tela

Aplicativo desktop P2P (WebRTC) com seleção de tela/janela, áudio do sistema inteiro ou áudio isolado por aplicativo (no Linux via PipeWire).

## Estrutura

- `packages/shared`: protocolo e validadores de sinalização WebRTC.
- `apps/signaling`: servidor WebSocket leve para pareamento de salas multi-transmissão (até 7 participantes simultâneos, onde qualquer participante pode transmitir e assistir aos demais com controle de volume individual).
- `apps/desktop`: app Electron + React + Vite (Linux/macOS) com captura de vídeo (`desktopCapturer`) e áudio (`pactl`/`parecord` + `AudioWorklet` no Linux). No Windows, o release é o cliente Rust portátil único (`rust/`), sem Electron.

## Requisitos

- **Node.js >= 20** e npm (o CI e o Docker usam Node 24).
- Linux: PipeWire (`pw-record`, `pw-dump`, `pw-link`) ou PulseAudio (`pactl`, `parecord`) instalados para captura de áudio — veja Troubleshooting.
- Windows: use o cliente Rust portátil único (exe) do release; o desktop Electron não é distribuído para Windows.

## Como rodar

### Papéis dos servidores de sinalização

O servidor Rust (`rust/crates/salinha-signaling`) é a implementação canônica para deploy e produção; o `Dockerfile` compila esse crate. `apps/signaling` (TypeScript) permanece como servidor de desenvolvimento local (`npm run dev:signaling`). Os dois implementam o mesmo protocolo e mantêm limites e regras de segurança equivalentes; mudanças nesses contratos devem ser acompanhadas por testes nos dois servidores. A CI Rust também roda quando o `Dockerfile` muda.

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
- **Windows**: release é o cliente Rust portátil único (`salinha-desktop.exe`), **sem assinatura de código**; o áudio nativo do Windows é responsabilidade do cliente Rust (`rust/crates/salinha-media`), não do Electron.
- **macOS**: fallback multiplataforma (`none`); isolamento por aplicativo não é habilitado no adaptador atual.

## Scripts

- `npm test` — testes unitários/de integração (`vitest`) em todos os workspaces.
- `npm run test:coverage` — testes com relatório e thresholds de cobertura por workspace.
- `npm run typecheck` — tipos TypeScript em todos os workspaces.
- `npm run lint` — ESLint (raiz).
- `npm run format` / `npm run format:check` — Prettier (escrita / verificação).
- `npm run version:check` — falha se as versões dos pacotes saírem de sincronia (fonte: `apps/desktop/package.json`; sincronize com `npm run version:sync`).
- `npm run build` — compila `shared`, `signaling` e `desktop`.
- `npm run dist:linux` — gera o `.AppImage` em `apps/desktop/release/`. (Não há `dist:win` do Electron: no Windows o release é o exe Rust portátil único, sem assinatura.)

O CI (`.github/workflows/ci.yml`) roda todos esses gates em push/PR; o workflow de release exige os mesmos gates antes de empacotar.

## Segurança e privacidade

- Salas podem ter **senha opcional**: defina-a ao criar a sala; quem entra precisa informar a mesma senha. Compartilhe código + senha só com quem deve assistir.
- Prefira servidor **`wss://`** — com `ws://` remoto, nomes e sinalização trafegam em claro (o app avisa na tela inicial).
- A mídia é WebRTC p2p; o servidor de sinalização em memória não grava nada em disco (reiniciar o servidor zera as salas) e existe um endpoint `GET /healthz`.
- Releases **não assinados**: o Windows/macOS pode exibir avisos de segurança na instalação.
- Veja [`SECURITY.md`](SECURITY.md) para reportar vulnerabilidades e [`CONTRIBUTING.md`](CONTRIBUTING.md) para desenvolver.

## Variáveis de ambiente

| Variável                     | Onde                     | Efeito                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| ---------------------------- | ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `VITE_SIGNALING_URL`         | build (desktop)          | URL `wss://`/`ws://` padrão do servidor embutida no executável. Releases por tag falham se ela estiver vazia.                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `VITE_ICE_SERVERS`           | build (desktop)          | JSON de ICE servers, ex.: `[{"urls":"turn:turn.exemplo.com:3478","username":"u","credential":"s"}]`. Sem ela, só STUN público (falha atrás de NAT simétrico/CGNAT). O cliente Rust Windows aceita `turn:` UDP/IPv4 e `turns:` TLS/TCP (IPv4+IPv6), com MD5/HMAC-SHA1 ou MESSAGE-INTEGRITY-SHA256 negociado via `PASSWORD-ALGORITHMS` (RFC 8489), sem downgrade. Os candidatos ICE do cliente Rust são dual-stack (host/srflx IPv4+IPv6). No release do GitHub, vem da variável/secret `VITE_ICE_SERVERS` do repositório quando definida. |
| `PORT` / `HOST`              | signaling                | Porta/host de escuta (padrão `8787` / `0.0.0.0`).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `TRUST_PROXY=1`              | signaling                | Atrás de reverse proxy confiável (Render/Fly), usa o `X-Forwarded-For` para os limites por IP. Sem isso, todos os clientes atrás do proxy compartilham o IP do proxy nos limites. Nunca ative sem proxy de confiança na frente.                                                                                                                                                                                                                                                                                                          |
| `SALINHA_DISABLE_HW_ACCEL=1` | runtime (desktop, Linux) | Desativa aceleração de hardware VA-API.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |

## Troubleshooting

**Áudio do sistema não aparece (Linux).** Verifique as ferramentas do PipeWire/PulseAudio:

```bash
which pw-record pw-dump pw-link pactl parecord
pactl get-default-sink
```

Sem elas, a captura de áudio fica indisponível (só vídeo). Se você instalou as ferramentas com o app aberto, reinicie o app (a detecção é cacheada por 60 s).

**Participante entra na sala mas o vídeo nunca conecta.** É o caso clássico de NAT simétrico/CGNAT: sem um servidor TURN, o WebRTC não tem como atravessar. Suba um TURN (ex.: coturn), defina `VITE_ICE_SERVERS` no build e confirme que as portas UDP do TURN estão liberadas no firewall. Os dois lados precisam do mesmo TURN para conexão direta.

**“Senha da sala inválida ou ausente”.** A sala foi criada com senha; informe exatamente a mesma no campo “Senha da sala” ao entrar. Senhas não são salvas no histórico local.

**Sala sumiu após reiniciar o servidor.** As salas vivem apenas em memória: reiniciar o servidor as zera. Clientes que caíram voltam à sala automaticamente por até 10 tentativas de reconexão (~2 min); depois disso o app volta ao lobby com um aviso e só reentra se você pedir. Um código encerrado com **Sair da sala** (último participante) fica bloqueado por 10 minutos antes de poder ser recriado (`ROOM_ENDED`).

**Windows: áudio isolado indisponível no Electron.** O release Windows é o cliente Rust portátil único (`rust/crates/salinha-media`); o desktop Electron (Linux/macOS) não é o alvo de distribuição para Windows.

**AppImage não acha ferramentas de áudio do host.** O app limpa `LD_LIBRARY_PATH` injetado pelo AppImage antes de chamar `pactl`/`pw-record`; se mesmo assim falhar, rode com `SALINHA_DISABLE_HW_ACCEL=1` e use “Copiar diagnóstico” na tela inicial para anexar os logs recentes ao reportar o problema.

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
# Windows: baixe o exe Rust portátil único do release (sem assinatura); não há dist:win do Electron.
```

O artefato Linux ficará em `apps/desktop/release/`.

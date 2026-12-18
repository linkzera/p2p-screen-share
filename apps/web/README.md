# Salinha Web — assistir pelo navegador

Viewer **somente leitura** (não transmite): um amigo abre a página, entra com o
código da sala e assiste à tela de quem está transmitindo pelo app Salinha
(desktop Rust ou Android). A mídia é WebRTC P2P direta entre o transmissor e
cada espectador (H.264 + Opus, DTLS-SRTP) — a página é só a interface.

## Desenvolvimento local

Pré-requisito: o workspace `@p2p/shared` precisa estar compilado (dist).

```bash
npm ci
npm run dev:web          # Vite em http://localhost:5173
```

Sem parâmetros, o viewer aponta para `ws://127.0.0.1:8787` (sinalização local).
Para testar ponta a ponta: rode a sinalização local (`npm run dev:signaling`),
abra o app desktop, crie uma sala, inicie a transmissão e entre no viewer com
o código da sala.

## Deploy

São duas peças independentes:

1. **Página (Cloudflare Pages, grátis)** — site estático, sem Functions.
2. **Sinalização (processo WebSocket de longa duração)** — o servidor Rust
   `salinha-signaling` em container com **1 instância** (as salas vivem em
   memória). O Pages/Workers free não roda esse processo; as opções prontas
   são o blueprint `render.yaml` da raiz (Render, plano Free) ou um Fly.io
   qualquer (ver abaixo). A página se conecta nela via `wss://`.

### Cloudflare Pages

Dashboard → Workers & Pages → Create → Pages → Connect to Git (este
repositório, branch de produção):

| Campo            | Valor                                              |
| ---------------- | -------------------------------------------------- |
| Build command    | `npm ci && npm run build:web`                      |
| Build output dir | `apps/web/dist`                                    |
| Variável (env)   | `VITE_SIGNALING_URL=wss://seu-servidor` (opcional) |
| Variável (env)   | `VITE_TURN_CREDENTIALS_URL=https://...` (opcional) |
| Variável (env)   | `VITE_ICE_SERVERS=[...]` (opcional, ver TURN)      |

Plano Free do Pages: requisições a arquivos estáticos ilimitadas, 500 builds
/mês. Não há banda cobrada pela página — a mídia nunca passa pelo Pages.

Erguendo via CLI em vez de Git:

```bash
npm ci
npm run build:web
npx wrangler pages deploy apps/web/dist --project-name=salinha-web
```

### Sinalização (Cloudflare Worker + Durable Object)

A opção em produção é [`apps/signaling-worker`](../signaling-worker/README.md):
um Worker roteando WebSockets pra um único Durable Object (salas em storage,
sockets hibernáveis), sem servidor sempre ligado nem cold start:

```bash
cd apps/signaling-worker
npx wrangler deploy   # https://salinha-signaling.<sua-conta>.workers.dev
```

Configure a URL pública como `VITE_SIGNALING_URL` no build da página (é
embutida no bundle), ou deixe seus amigos passarem `?signaling=wss://...` no
link. O transmissor usa a mesma URL no campo de sinalização do app.

Alternativa com o mesmo protocolo: o servidor Rust em Docker
(`render.yaml` na raiz → Render Free/Fly, **1 instância** — o estado das
salas é em memória e escalar quebra as salas; no Free ele dorme após 15 min
sem tráfego, e o keepalive de 4 min dos clientes mantém a sala acordada).

## Link de convite

A página aceita parâmetros na query — é assim que você manda "o link" pro
amigo (ele só abre e já entra na sala):

```
https://salinha-web.pages.dev/?room=ABC123&signaling=wss://seu-servidor&name=Jo%C3%A3o
```

| Parâmetro   | Efeito                                                                  |
| ----------- | ----------------------------------------------------------------------- |
| `room`      | Código da sala (3–20 chars); presente ⇒ entra direto                    |
| `signaling` | `ws://`/`wss://` do servidor (prioridade sobre o build)                 |
| `name`      | Nome exibido na sala                                                    |
| `password`  | Senha da sala, se houver (vai para a URL/histórico: só em link privado) |
| `turn`      | URL do endpoint de credenciais TURN (prioridade sobre o build)          |

Sem `room`, a página mostra o formulário (servidor, código, nome, senha).

## TURN / NAT

Por padrão o viewer usa STUN público (`stun.cloudflare.com` + Google), igual
ao desktop. Redes com CGNAT/NAT simétrico dos **dois** lados podem não
conectar sem TURN. A mídia que passar por TURN é retransmitida pelo provedor
TURN — confira cotas/preço dele (o TURN do Cloudflare Realtime tem uma cota
gratuita generosa e só cobra o excedente).

**Forma recomendada (Cloudflare Realtime, sem vazar segredo):** suba o Worker
[`apps/turn-worker`](../turn-worker/README.md), que guarda o token da API como
secret e gera credenciais TURN curtas sob demanda. Depois defina
`VITE_TURN_CREDENTIALS_URL=https://salinha-turn.<sua-conta>.workers.dev/ice-servers`
no Pages (ou `?turn=` no link): o viewer busca as credenciais ao entrar na
sala e as usa junto do STUN padrão; se o endpoint falhar, segue só com STUN.

**Alternativa simples (não recomendada pra segredo real):** fixar
`VITE_ICE_SERVERS` no Pages com o JSON aceito pelo desktop
(`[{ "urls": [...], "username": ..., "credential": ... }]`). Atenção: isso é
embutido no bundle **público** da página — qualquer visitante vê essas
credenciais. Use somente credenciais curtas ou públicas por natureza; nunca
um token-mestre nem segredo de longa duração.

## Cloudflare Realtime (SFU/TURN) — fase 2, ainda não integrada

O viewer atual é P2P, suficiente para o teto do protocolo (sala máx. de 7
participantes) — com 1 transmissor + até 6 espectadores, o custo é o upload
do transmissor multiplicado por espectador. Para desacoplar isso (1 envio,
N espectadores) o passo seguinte seria:

- **SFU:** modo "publicar no Cloudflare Realtime" no transmissor desktop
  (sessão/oferecer→SFU via API HTTPS, com o App Secret num backend confiável
  — hoje Workers) e o viewer assinando as faixas publicadas. Exige também
  rever o teto de participantes para espectadores.
- **TURN do Realtime (já integrado ao viewer P2P):** o Worker em
  [`apps/turn-worker`](../turn-worker/README.md) gera credenciais curtas com o
  token guardado como secret; o viewer as busca via `VITE_TURN_CREDENTIALS_URL`
  (o token nunca vai pro navegador). Falta só você fazer o deploy dele e
  rotacionar o token usado no setup.

Até o SFU, nenhum segredo do Cloudflare precisa estar no bundle da página —
e com o TURN, nenhum está.

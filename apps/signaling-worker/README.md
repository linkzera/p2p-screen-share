# salinha-signaling — sinalização em Cloudflare Worker + Durable Object

Implementação do mesmo protocolo dos servidores Rust/TypeScript
(`@p2p/shared`, `PROTOCOL_VERSION = 1`) rodando 100% no Cloudflare:
um Worker roteia WebSockets pra **um único Durable Object** (`global`) que
guarda as salas. Salas e tombstones ficam em storage do DO; participantes
são reconstruídos dos attachments dos WebSockets hibernáveis (o objeto pode
dormir entre mensagens sem perder a sala). Alarm periódico (30 s) só para
expirar tombstones; peer sai pelo fechamento do socket (sem ping de protocolo
na API hibernável, silêncio de aplicação não prova morte — cliente idle é legítimo).

Limites idênticos aos outros servidores: 7 participantes/sala, tetos de
salas/peers/conexões por IP, token bucket por conexão, tentativas de sala
por minuto e tombstone de sala encerrada (10 min).

## Deploy

```bash
cd apps/signaling-worker
npx wrangler login   # uma vez (OAuth no navegador)
npx wrangler deploy
```

URL pública: `https://salinha-signaling.<sua-conta>.workers.dev`
(health check em `GET /healthz`).

## Clientes

- **Desktop/Android:** aponte a sinalização pra
  `wss://salinha-signaling.<sua-conta>.workers.dev` (campo no lobby do
  desktop, ou `VITE_SIGNALING_URL` no build).
- **Viewer web:** `VITE_SIGNALING_URL=wss://...` no build da página
  (ver [`apps/web/README.md`](../web/README.md)).

## Notas

- Os contadores anti-abuso por IP (tentativas de sala) e o token bucket
  vivem em memória/attachment: dormir acordado o DO os reseta — aceitável
  pro uso entre amigos; os limites estruturais (tamanho de sala, tetos,
  validações do protocolo) são permanentes.
- Alternativas com o mesmo protocolo: servidor Rust em Docker
  (Render/Fly, blueprint `render.yaml` na raiz) e servidor TypeScript local
  (`apps/signaling`).

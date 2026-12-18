# salinha-turn — credenciais TURN curtas (Cloudflare Worker)

Worker mínimo que guarda o token da API do Cloudflare Realtime como **secret**
e devolve credenciais TURN temporárias para o viewer web (`apps/web`)
consumir via `VITE_TURN_CREDENTIALS_URL` / `?turn=`. O token nunca entra no
código, no Git nem no bundle da página.

## Deploy (uma vez)

Pré-requisito: conta Cloudflare com uma chave TURN criada em
**Realtime → TURN** (o ID dela vai no `wrangler.toml`; o token da API é outra
coisa — um API Token com permissão Realtime).

```bash
cd apps/turn-worker
# 1. ID da chave TURN (não é segredo) em wrangler.toml -> [vars] TURN_KEY_ID
npx wrangler login                      # uma vez, abre o navegador
npx wrangler secret put TURN_API_TOKEN  # cola o token quando pedir (não commitar!)
npx wrangler deploy
```

Saída do deploy: uma URL `https://salinha-turn.<sua-conta>.workers.dev`. Teste:

```bash
curl https://salinha-turn.<sua-conta>.workers.dev/ice-servers
# {"iceServers":[{"urls":[...],"username":"...","credential":"..."}]}
```

## Uso no viewer

No projeto do Cloudflare Pages, defina
`VITE_TURN_CREDENTIALS_URL=https://salinha-turn.<sua-conta>.workers.dev/ice-servers`
antes de buildar (ou passe `?turn=<url>` no link de convite). O viewer busca
as credenciais ao entrar na sala e as usa como ICE servers, junto do STUN
padrão. Se o endpoint falhar, ele segue só com STUN.

## Notas

- TTL das credenciais: `TURN_TTL_SECONDS` no `wrangler.toml` (padrão 3600).
- O endpoint é público por design (a página é pública): qualquer pessoa pode
  pedir credenciais e consumir a cota TURN gratuita. Para amarrar, defina a
  variável `TURN_ALLOWED_ORIGIN=https://seu-site.pages.dev` (via
  `wrangler secret put` ou no dashboard) — pedidos de outra origem recebem 403.
- Rodar o token do outro lado: se você colou o token em chat/código, **gire o
  token** no dashboard depois de configurá-lo como secret.

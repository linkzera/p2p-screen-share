// Gera credenciais TURN curtas do Cloudflare Realtime para o viewer web.
//
// O token-mestre (TURN_API_TOKEN) fica só aqui, como secret do Worker; o
// navegador recebe apenas credenciais temporárias (username/credential com
// TTL). Endpoint público por design: qualquer visitante da página pode pedir
// credenciais — a cota gratuita do TURN é o limite. Para restringir, defina
// TURN_ALLOWED_ORIGIN com a origem do site (ex.: https://salinha-web.pages.dev).

const DEFAULT_TTL_SECONDS = 3600;

export default {
  async fetch(request, env) {
    const corsHeaders = {
      'access-control-allow-origin': env.TURN_ALLOWED_ORIGIN || '*',
      'access-control-allow-methods': 'GET, OPTIONS',
      'access-control-allow-headers': 'content-type',
    };

    if (request.method === 'OPTIONS') {
      return new Response(null, { status: 204, headers: corsHeaders });
    }

    const url = new URL(request.url);
    if (url.pathname !== '/ice-servers') {
      return Response.json({ error: 'not found' }, { status: 404, headers: corsHeaders });
    }
    if (request.method !== 'GET') {
      return Response.json({ error: 'method not allowed' }, { status: 405, headers: corsHeaders });
    }
    if (env.TURN_ALLOWED_ORIGIN && request.headers.get('origin') !== env.TURN_ALLOWED_ORIGIN) {
      return Response.json({ error: 'origin not allowed' }, { status: 403, headers: corsHeaders });
    }
    if (!env.TURN_API_TOKEN || !env.TURN_KEY_ID) {
      return Response.json({ error: 'turn not configured' }, { status: 503, headers: corsHeaders });
    }

    const ttl = Number.parseInt(env.TURN_TTL_SECONDS ?? '', 10) || DEFAULT_TTL_SECONDS;

    let upstream;
    try {
      upstream = await fetch(
        `https://rtc.live.cloudflare.com/v1/turn/keys/${env.TURN_KEY_ID}/credentials/generate-ice-servers`,
        {
          method: 'POST',
          headers: {
            Authorization: `Bearer ${env.TURN_API_TOKEN}`,
            'Content-Type': 'application/json',
          },
          body: JSON.stringify({ ttl }),
        },
      );
    } catch {
      return Response.json(
        { error: 'turn upstream unreachable' },
        { status: 502, headers: corsHeaders },
      );
    }
    if (!upstream.ok) {
      return Response.json(
        { error: 'turn upstream failed' },
        { status: 502, headers: corsHeaders },
      );
    }

    const data = await upstream.json().catch(() => null);
    const iceServers = Array.isArray(data?.iceServers) ? data.iceServers : [];
    return Response.json(
      { iceServers },
      { headers: { ...corsHeaders, 'cache-control': 'no-store' } },
    );
  },
};

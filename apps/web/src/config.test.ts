import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  DEFAULT_ICE_SERVERS,
  DEFAULT_SIGNALING_URL,
  fetchRemoteIceServers,
  fetchSignalingIceServers,
  iceServersHttpUrlForSignaling,
  isValidSignalingUrl,
  parseIceServersJson,
  parseInvitePaste,
  resolveWebConfig,
} from './config.js';

describe('isValidSignalingUrl', () => {
  it('aceita ws/wss com host e rejeita o resto', () => {
    expect(isValidSignalingUrl('wss://sala.example.com')).toBe(true);
    expect(isValidSignalingUrl('ws://127.0.0.1:8787')).toBe(true);
    expect(isValidSignalingUrl('http://sala.example.com')).toBe(false);
    expect(isValidSignalingUrl('sala.example.com:8787')).toBe(false);
    expect(isValidSignalingUrl('')).toBe(false);
    expect(isValidSignalingUrl('wss://user:pass@sala.example.com')).toBe(false);
    expect(isValidSignalingUrl('wss://sala.example.com/#frag')).toBe(false);
  });
});

describe('resolveWebConfig', () => {
  it('usa defaults de desenvolvimento sem env nem query', () => {
    const config = resolveWebConfig({}, '');
    expect(config.signalingUrl).toBe(DEFAULT_SIGNALING_URL);
    expect(config.roomCode).toBe('');
    expect(config.iceServers).toEqual(DEFAULT_ICE_SERVERS);
  });

  it('usa VITE_SIGNALING_URL do build quando nao ha override na query', () => {
    const config = resolveWebConfig({ VITE_SIGNALING_URL: 'wss://build.example.com' }, '');
    expect(config.signalingUrl).toBe('wss://build.example.com');
  });

  it('prioriza ?signaling= valido e ignora valor invalido', () => {
    expect(resolveWebConfig({}, '?signaling=wss://link.example.com').signalingUrl).toBe(
      'wss://link.example.com',
    );
    expect(
      resolveWebConfig({ VITE_SIGNALING_URL: 'wss://build.example.com' }, '?signaling=nope')
        .signalingUrl,
    ).toBe('wss://build.example.com');
  });

  it('normaliza e valida codigo da sala vindo do link de convite', () => {
    expect(resolveWebConfig({}, '?room=abc123&name=-link&password=segredo').roomCode).toBe(
      'ABC123',
    );
    expect(resolveWebConfig({}, '?room=ab').roomCode).toBe('');
    expect(resolveWebConfig({}, '?room=a%20b').roomCode).toBe('');
  });
});

describe('resolveWebConfig (endpoint de credenciais TURN)', () => {
  it('aceita ?turn= válido com prioridade sobre o env', () => {
    expect(
      resolveWebConfig(
        { VITE_TURN_CREDENTIALS_URL: 'https://env.example.com/ice-servers' },
        '?turn=https://link.example.com/ice-servers',
      ).turnCredentialsUrl,
    ).toBe('https://link.example.com/ice-servers');
    expect(
      resolveWebConfig({ VITE_TURN_CREDENTIALS_URL: 'https://env.example.com/ice-servers' }, '')
        .turnCredentialsUrl,
    ).toBe('https://env.example.com/ice-servers');
  });

  it('ignora endpoint TURN inválido', () => {
    expect(
      resolveWebConfig({}, '?turn=ftp://x.example.com/ice').turnCredentialsUrl,
    ).toBeUndefined();
    expect(
      resolveWebConfig({}, '?turn=https://user:pass@x.example.com/ice').turnCredentialsUrl,
    ).toBeUndefined();
    expect(resolveWebConfig({}, '').turnCredentialsUrl).toBeUndefined();
  });

  it('query TURN inválida cai para o endpoint válido do build (com aviso)', () => {
    const config = resolveWebConfig(
      { VITE_TURN_CREDENTIALS_URL: 'https://env.example.com/ice-servers' },
      '?turn=ftp://invalido',
    );
    expect(config.turnCredentialsUrl).toBe('https://env.example.com/ice-servers');
    expect(config.warnings).toHaveLength(1);
  });
});

describe('fetchRemoteIceServers', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('filtra somente entradas ICE válidas da resposta', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({
        ok: true,
        json: async () => ({
          iceServers: [
            { urls: ['turn:turn.example.com:3478'], username: 'user', credential: 'secret' },
            { urls: [] },
            'lixo',
          ],
        }),
      })),
    );

    await expect(fetchRemoteIceServers('https://turn.example.com/ice-servers')).resolves.toEqual([
      { urls: ['turn:turn.example.com:3478'], username: 'user', credential: 'secret' },
    ]);
  });

  it('retorna [] em erro de rede ou status nao-ok (viewer segue com STUN)', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => {
        throw new Error('offline');
      }),
    );
    await expect(fetchRemoteIceServers('https://turn.example.com/ice-servers')).resolves.toEqual(
      [],
    );

    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({ ok: false, status: 503, json: async () => ({}) })),
    );
    await expect(fetchRemoteIceServers('https://turn.example.com/ice-servers')).resolves.toEqual(
      [],
    );
  });

  it('aborta por timeout aos 4s e retorna []', async () => {
    vi.useFakeTimers();
    try {
      vi.stubGlobal(
        'fetch',
        vi.fn(
          (_url: string, init?: { signal?: AbortSignal }) =>
            new Promise<Response>((_resolve, reject) => {
              init?.signal?.addEventListener('abort', () => reject(new Error('aborted')));
            }),
        ),
      );
      const pending = fetchRemoteIceServers('https://turn.example.com/ice-servers');
      await vi.advanceTimersByTimeAsync(4_000);
      await expect(pending).resolves.toEqual([]);
    } finally {
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });
});

describe('ice servers do servidor de sinalização', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('deriva a URL HTTP(S) de /api/ice-servers a partir do ws/wss', () => {
    expect(iceServersHttpUrlForSignaling('wss://sala.example.com')).toBe(
      'https://sala.example.com/api/ice-servers',
    );
    expect(iceServersHttpUrlForSignaling('wss://sala.example.com/ws/')).toBe(
      'https://sala.example.com/ws/api/ice-servers',
    );
    expect(iceServersHttpUrlForSignaling('ws://127.0.0.1:8787')).toBe(
      'http://127.0.0.1:8787/api/ice-servers',
    );
    expect(iceServersHttpUrlForSignaling('https://sala.example.com')).toBeNull();
    expect(iceServersHttpUrlForSignaling('lixo')).toBeNull();
  });

  it('aceita array cru (signaling) e objeto { iceServers } (turn-worker)', async () => {
    const fetchMock = vi.fn(async () => ({
      ok: true,
      json: async () => [
        { urls: 'turn:turn.example.com:80?transport=udp', username: 'u', credential: 'c' },
        { urls: 'stun:stun.example.com:3478' },
        { urls: 'http://ataque.example.com/ice' },
      ],
    }));
    vi.stubGlobal('fetch', fetchMock);

    await expect(fetchSignalingIceServers('wss://sala.example.com')).resolves.toEqual([
      { urls: ['turn:turn.example.com:80?transport=udp'], username: 'u', credential: 'c' },
      { urls: ['stun:stun.example.com:3478'] },
    ]);
    expect(fetchMock).toHaveBeenCalledWith(
      'https://sala.example.com/api/ice-servers',
      expect.objectContaining({ headers: { accept: 'application/json' } }),
    );

    vi.stubGlobal(
      'fetch',
      vi.fn(async () => ({
        ok: true,
        json: async () => ({
          iceServers: [
            { urls: ['turns:turn.example.com:443?transport=tcp'], username: 'u', credential: 'c' },
          ],
        }),
      })),
    );
    await expect(fetchSignalingIceServers('wss://sala.example.com')).resolves.toEqual([
      { urls: ['turns:turn.example.com:443?transport=tcp'], username: 'u', credential: 'c' },
    ]);
  });
});

describe('parseIceServersJson', () => {
  it('mantem entradas validas (padrao RTCIceServer) e acrescenta o STUN padrao', () => {
    const raw = JSON.stringify([
      { urls: ['turn:turn.example.com:3478'], username: 'user', credential: 'secret' },
      { urls: 'stun:stun.example.com:3478' },
      { urls: [] },
      'lixo',
    ]);
    const servers = parseIceServersJson(raw);
    expect(servers[0]).toEqual({
      urls: ['turn:turn.example.com:3478'],
      username: 'user',
      credential: 'secret',
    });
    expect(servers[1]).toEqual({ urls: ['stun:stun.example.com:3478'] });
    expect(servers.at(-1)).toEqual(DEFAULT_ICE_SERVERS[0]);
  });

  it('cai para o padrao com JSON invalido ou vazio', () => {
    expect(parseIceServersJson('não-json')).toEqual(DEFAULT_ICE_SERVERS);
    expect(parseIceServersJson('   ')).toEqual(DEFAULT_ICE_SERVERS);
    expect(parseIceServersJson(undefined)).toEqual(DEFAULT_ICE_SERVERS);
    expect(parseIceServersJson('{"urls":"stun:x"}')).toEqual(DEFAULT_ICE_SERVERS);
  });
});

describe('resolveWebConfig (lembrado, avisos e auto-join)', () => {
  it('usa valores lembrados quando a query não traz nada (sem auto-join)', () => {
    const config = resolveWebConfig({}, '', {
      signalingUrl: 'wss://lembrado.example.com',
      roomCode: 'def456',
      displayName: 'Ana',
    });
    expect(config.signalingUrl).toBe('wss://lembrado.example.com');
    expect(config.roomCode).toBe('DEF456');
    expect(config.displayName).toBe('Ana');
    expect(config.autoJoin).toBe(false);
    expect(config.warnings).toEqual([]);
  });

  it('sala válida na query liga autoJoin; inválida gera aviso e mantém o texto', () => {
    const valid = resolveWebConfig({}, '?room=abc123');
    expect(valid.autoJoin).toBe(true);
    expect(valid.roomCode).toBe('ABC123');
    expect(valid.warnings).toEqual([]);

    const invalid = resolveWebConfig({}, '?room=ab&signaling=nope&password=x', {
      roomCode: 'DEF456',
    });
    expect(invalid.autoJoin).toBe(false);
    expect(invalid.roomCode).toBe('DEF456'); // cai para o lembrado
    expect(invalid.roomQueryRaw).toBe('AB'); // texto inválido preservado p/ correção
    expect(invalid.password).toBeUndefined();
    expect(invalid.warnings).toHaveLength(3);
  });
});

describe('parseInvitePaste', () => {
  it('extrai parâmetros de um link de convite completo', () => {
    const out = parseInvitePaste(
      'https://salinha.example.com/?room=abc123&signaling=wss://sig.example.com&name=Ana&password=segredo1',
    );
    expect(out).toEqual({
      signalingUrl: 'wss://sig.example.com',
      roomCode: 'ABC123',
      roomQueryRaw: 'ABC123',
      displayName: 'Ana',
      password: 'segredo1',
    });
  });

  it('aceita query string solta e código solto com espaços', () => {
    expect(parseInvitePaste('?room=xyz789')).toMatchObject({ roomCode: 'XYZ789' });
    expect(parseInvitePaste(' abc 123 ')).toEqual({
      roomCode: 'ABC123',
      roomQueryRaw: 'ABC123',
    });
  });
});

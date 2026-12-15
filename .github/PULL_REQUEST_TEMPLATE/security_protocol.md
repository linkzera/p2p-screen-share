## Resumo da mudança crítica

<!-- Descreva a alteração em protocolo, sinalização, IPC, CSP, autenticação/senha ou build/release. -->

## Issue / Advisory relacionado

<!-- Se for vulnerabilidade, NÃO publique detalhes exploráveis antes da coordenação via Security Advisories. -->

## Checagens obrigatórias (Protocolo / Segurança)

- [ ] Compatibilidade de protocolo verificada (`PROTOCOL_VERSION`, limites de tamanho e parsers nos dois lados)
- [ ] Testes nos dois lados (cliente e servidor) atualizados em `protocol.test.ts` / `server.test.ts`
- [ ] Senhas de sala, tokens e SDP completo não são logados

## Checklist de CI

- [ ] `npm run version:check`
- [ ] `npm run lint` e `npm run format:check`
- [ ] `npm run typecheck`
- [ ] `npm run test:coverage` e `npm run build`

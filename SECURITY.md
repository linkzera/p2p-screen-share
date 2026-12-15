# Política de segurança

## Reportando uma vulnerabilidade

Não abra uma issue pública para vulnerabilidades exploráveis (por exemplo: bypass de sala/senha, execução de código ou vazamento de mídia entre salas).

Use **GitHub Security Advisories** (“Report a vulnerability”) neste repositório ou contate o mantenedor por um canal privado do projeto. Inclua descrição, impacto, passos para reproduzir, versões do cliente e do servidor de sinalização afetadas e, se houver, um proof-of-concept mínimo.

Procuramos responder em até 7 dias e coordenar a correção antes da divulgação pública.

## Limites de segurança e privacidade

- A mídia usa WebRTC DTLS-SRTP entre participantes. O servidor de sinalização encaminha mensagens de pareamento; elas incluem metadados, SDP/ICE e candidatos ICE, que podem revelar endereços IP. Com TURN, o tráfego de mídia pode passar pelo servidor TURN.
- Salas aceitam senha opcional, mas ela não substitui um código de sala difícil de adivinhar. Compartilhe o código e a senha somente com quem deve participar.
- Use `wss://` em redes não confiáveis. Com `ws://`, nomes e sinalização não têm criptografia de transporte.
- Os servidores de sinalização mantêm salas em memória; reiniciar o processo encerra as salas. Não há persistência de sala no servidor.
- Clientes desktop atuais são aplicativos nativos Rust para Windows e Linux e não têm assinatura de código. Baixe executáveis apenas das [releases oficiais](https://github.com/linkzera/salinha-p2p-releases/releases).
- O cliente Android é distribuído como APK e não oferece todos os recursos disponíveis no desktop. Instale APKs somente das releases oficiais.
- Diagnósticos locais podem conter estado da conexão e logs recentes. Revise-os antes de compartilhá-los publicamente; nunca envie senhas, credenciais TURN ou SDP completo em relatos.

## Versões suportadas

Correções de segurança são aplicadas à versão mais recente publicada e ao `master`.

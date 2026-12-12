# Política de segurança

## Reportando uma vulnerabilidade

Não abra uma issue pública para vulnerabilidades exploráveis (ex.: bypass de sala/senha, execução de código, vazamento de mídia entre salas).

Use **GitHub Security Advisories** (“Report a vulnerability”) neste repositório, ou contate o mantenedor por um canal privado do projeto. Inclua: descrição, impacto, passos para reproduzir, versões do app e do servidor de sinalização afetadas e, se houver, um proof-of-concept mínimo.

Procuramos responder em até 7 dias e coordenar a correção antes da divulgação pública.

## O que o projeto protege (e o que não protege)

- A mídia (tela/áudio) trafega **p2p via WebRTC (DTLS-SRTP)** entre os participantes; o servidor de sinalização só vê metadados de pareamento (códigos de sala, nomes de exibição, SDP/ICE — que incluem IPs candidatos).
- Salas podem ter **senha opcional** (definida na criação; exigida dos que entram). Senha não substitui um código de sala difícil de adivinhar: compartilhe ambos apenas com quem deve assistir.
- Use sempre servidor **`wss://`** em rede não confiável. `ws://` remoto transmite nomes e sinalização em claro (o app avisa na tela inicial).
- Os releases atuais **não são assinados** (Windows/macOS podem mostrar avisos do sistema). Baixe apenas do repositório oficial de releases.
- Logs locais (`salinha.log` no diretório de logs do SO) e o botão “Copiar diagnóstico” **não incluem senhas**, mas incluem estado da conexão e logs recentes — revise antes de compartilhar publicamente.

## Versões suportadas

Correções de segurança são aplicadas à versão mais recente publicada e ao `master`.

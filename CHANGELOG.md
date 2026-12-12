# Changelog

Todas as mudanças notáveis do **Salinha P2P** estão documentadas neste arquivo.

## v0.3.2

- Salas com **senha opcional**: defina-a ao criar a sala e informe a mesma senha ao entrar; senhas nunca são salvas no histórico nem registradas em logs.
- Servidor de sinalização reforçado: limites anti-abuso (tamanho de mensagens, taxa por conexão, tentativas de sala por IP, tetos de salas/participantes), endpoint de saúde (`GET /healthz`) e encerramento gracioso.
- WebRTC mais resiliente: recuperação automática quando a conexão P2P cai, renegociação segura ao trocar de tela/áudio, detecção do fechamento da janela compartilhada e pausa do envio de vídeo apenas para quem ocultou a transmissão (economia de banda sem afetar os demais participantes).
- Segurança do app desktop: renderer com sandbox, política de conteúdo (CSP), validação das chamadas IPC, navegação restrita e destino de captura nunca substituído silenciosamente quando a fonte some.
- Diagnóstico mais fácil: botão **Copiar diagnóstico** na tela inicial e dentro da sala, com log local rotativo; aviso quando o servidor de sinalização usa `ws://` sem criptografia.
- Seletor de fontes guarda a última qualidade e o modo de áudio escolhidos e mostra o ícone de cada janela.
- Electron atualizado (35 → 45) e electron-builder 26, com correções de dependências de build.

## v0.3.1

- Transmissões remotas agora iniciam mutadas por padrão (volume base 50% ao desmutar) na primeira conexão.
- Preferências de volume e mudo por participante são salvas localmente e restauradas automaticamente ao reconectar ou reentrar na sala.

## v0.3.0

- Aceleração de vídeo por hardware (VA-API) ativada por padrão no Linux (Electron/Chromium) para reduzir o uso de CPU em transmissões WebRTC, com fallback via `SALINHA_DISABLE_HW_ACCEL=1`.
- Preferência por codecs leves/acelerados por hardware (H.264/VP8) também no recebimento de streams e aplicação confiável dos parâmetros de encoding WebRTC após a negociação SDP.
- Suporte a códigos de sala fixos/personalizados com criação automática ao entrar.

## v0.2.4

- Opção de ocultar e reexibir transmissões específicas na sala (pelo cabeçalho do tile ou pela barra de participantes), desabilitando as tracks remotas ocultas.
- Otimização de encoding WebRTC, batching de IPC de áudio e redução de overhead no renderer.
- Keep-alive (`ping`/`pong`) no servidor de sinalização e reconexão automática no cliente com reentrada automática na sala.

## v0.2.3

- Exclusão automática de Discord, Vesktop e Salinha da captura de áudio da transmissão para evitar eco.

## v0.2.2

- Nomes de artefatos compatíveis com GitHub para funcionamento correto do auto-updater.

## v0.2.1

- Captura de áudio isolado por janela/aplicativo no Windows via WASAPI Process Loopback.

## v0.2.0

- Salas multi-transmissão (até 7 participantes simultâneos), controle de volume individual por participante e banner de progresso de atualização.

## v0.1.3

- Correções na captura de áudio no Windows/Linux e na prévia de vídeo do transmissor.

## v0.1.2

- Correção no workflow de build (`--publish never` no `electron-builder`).

## v0.1.1

- Auto-updater, histórico local de servidores/salas e publicação de releases no repositório público.

## v0.1.0

- Versão inicial do Salinha P2P com transmissão WebRTC, isolamento de áudio no Linux via PipeWire, servidor de sinalização e builds para Linux, Windows e macOS.

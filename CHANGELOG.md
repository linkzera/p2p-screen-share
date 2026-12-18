# Changelog

Todas as mudanças notáveis do **Salinha P2P** estão documentadas neste arquivo.

## v0.8.14

- **Correção de conexão P2P/viewer web**: o desktop renova automaticamente as credenciais TURN do servidor quando a alocação é rejeitada (em vez de ficar preso ao cache), e prioriza as credenciais obtidas em runtime sobre as embutidas no build.
- **Viewer web**: busca STUN/TURN no `/api/ice-servers` do próprio servidor de sinalização (CORS habilitado nos servidores Rust e TypeScript) e no turn-worker, descarta TURN estático antigo e mostra erro acionável quando o ICE falha.

## v0.8.13

- **Viewer web (novo)**: página somente-leitura para assistir pelo navegador (mídia P2P com quem transmite), com convite por link, reconexão com backoff, pausa ao ocultar a aba e controles por transmissão (som, pausar, destacar, tela cheia); hospedada no Cloudflare Pages.
- **Sinalização em Cloudflare (novo)**: servidor de sinalização em Worker + Durable Object com o mesmo protocolo e limites dos servidores Rust/TypeScript (`apps/signaling-worker`), como alternativa ao servidor em container.
- **TURN no Cloudflare**: credenciais TURN curtas geradas sob demanda por Worker (`apps/turn-worker`, token só como secret) para atravessar CGNAT/NAT simétrico; o viewer as busca ao entrar na sala.

## v0.8.12

- **Sala (desktop e Android)**: transmissões ocultas deixam de ocupar tiles ou o player principal; a grade reorganiza só as visíveis e uma faixa compacta permite mostrá-las de novo.

## v0.8.11

- **Correção da transmissão no Windows**: a captura de tela sem padding de linha enviava frames vazios, deixando o preview local parado em “Aguardando primeiro frame…” e nenhum quadro codificado; o buffer da captura agora é copiado/movido conforme o formato retornado pela API de captura.

## v0.8.10

- **Desempenho ao transmitir (desktop)**: o preview local passa a ser produzido no tamanho do encode, com buffer reaproveitado e ritmo conforme a janela (desligado quando minimizado ou com o preview oculto, reduzido com o jogo em foco); a textura de vídeo sai do slot sem clonar os pixels na thread de UI; a captura não copia mais o frame duas vezes; e a conversão RGBA→I420 deixou de paralelizar por todos os cores a cada frame, reduzindo a contenção com o jogo sendo transmitido.

## v0.8.9

- **Desempenho do desktop**: preparação de textura movida para a thread de decode, com buffers RGBA/Color32 reutilizados e conversão segura de RGBA para Color32; a listagem de fontes de captura passa a ser adiada até o lobby/sala.
- **Build e CI**: compilação Rust/Android e caches do CI otimizados (sccache, mold no CI Linux, perfil `dev-release` para iteração local e cache do runtime Flatpak no release).
- **Testes**: suítes JS e Rust mais rápidas com projetos do Vitest na raiz, esperas ativas no lugar de sleeps fixos e configuração do nextest.

## v0.8.8

- **Janela PiP no desktop**: a janela PiP mostra só a transmissão, sem moldura e sem sombra do Windows e sem barra interna de controles; redimensiona pelas bordas e cantos, arrastar no centro move a janela, e mutar/fechar ficam no menu do botão direito.

## v0.8.7

- **Transmissão de câmera no Android**: permite transmitir com a câmera frontal ou traseira e alternar entre elas durante a live.
- **Áudio do sistema no Linux**: captura áudio do sistema e por aplicativo com exclusão de eco via PipeWire/PulseAudio.
- **Estabilidade do Android**: melhora reconexão de sala e ICE, inicialização WebRTC, orientação da captura de tela, PiP e permissões do microfone.
- **Documentação**: adiciona checklist de validação em aparelho Android físico.

## v0.8.6

- **Empacotamento e distribuição Linux**: o release passa a publicar **AppImage**, **.deb** e **Flatpak** (`scripts/package-linux.sh`, `scripts/package-flatpak.sh`, metadados em `packaging/linux` e `packaging/flatpak`), além de `SHA256SUMS`; `release.yml` e `release-android.yml` leem a versão da raiz (`package.json`) e o build Rust embute `VITE_SIGNALING_URL`/`VITE_ICE_SERVERS`.
- **Updater no Linux**: seleciona o AppImage do release e, quando executado como AppImage, baixa, valida o SHA-256 e substitui o arquivo ao fechar; em `.deb`/Flatpak o aviso traz o link para baixar o pacote manualmente.
- **Limitação conhecida**: a captura de áudio do sistema e por aplicativo no Linux (com exclusão de eco) permanece acompanhada em SAL-17; o recebimento de áudio remoto com volume/mudo por participante funciona no Linux.

## v0.8.5

- **Cliente desktop Linux nativo em Rust**: adicionada captura de tela/janela via PipeWire ao cliente `salinha-desktop`, permitindo distribuir o mesmo cliente nativo Rust no Linux e Windows.
- **Remoção do Electron**: removidos `apps/desktop` e os fluxos de build/distribuição Electron. O cliente atual de desktop é Rust para Windows e Linux; a captura de áudio do sistema no Linux ainda não está disponível (SAL-17).
- **Build e release Rust**: CI Rust passou a validar também no Linux e o workflow de release prepara o binário desktop Linux junto ao Windows.
- **Versões sincronizadas**: workspace npm, Cargo e Android atualizados para v0.8.5.

## v0.8.4

- **Atualizador do desktop Windows**: ocultada a janela de console do PowerShell iniciada pelo atualizador ao instalar uma versão baixada.
- **Seleção de fontes no Linux**: correções no seletor de tela/janela para captura PipeWire, incluindo fluxos de captura que não estavam disponíveis corretamente em algumas sessões Wayland.

## v0.8.3

- **Release Android**: corrigida a preparação de assinatura do APK com keystore no workflow de release.
- **Workspace Rust**: `Cargo.lock` sincronizado com a versão 0.8.3.

## v0.8.2

- **Release**: versão dos pacotes sincronizada para 0.8.2.

## v0.8.1

- **Aplicativo Android nativo**: adicionado cliente Kotlin/Compose para entrar e criar salas, transmitir a tela do dispositivo e assistir a participantes via WebRTC.
- **CI e release Android**: incluídos testes/lint/build do APK e workflow próprio para publicar o APK Android nas releases.
- **Build e versão**: incluído `android/version.properties` e sincronização da versão Android com os pacotes npm e crates Rust.

## v0.8.0

- **Usabilidade e acessibilidade (Rust e Electron)**:
  - Lobby Rust com `ScrollArea` (sem cortes em janelas menores), navegação por `Enter` em sala/senha, aviso visível de URL inválida e toasts exibidos também no lobby e junto a erros.
  - Participantes conectados sem transmitir agora exibem `"assistindo"` em vez de `"conectando"`, grade com rolagem automática e limpeza do foco ao sair de tela cheia.
  - Electron com estados de carregamento distintos (`Entrar e Transmitir` / `Transmitir de novo`), chips de histórico acessíveis por `Tab`, `aria-label` nos tiles e correção da busca de aplicativos de áudio.
- **Performance e confiabilidade de mídia/RTC**:
  - Corrigido o tamanho de frame do `mixer_mode` em `salinha-media` (`1920` amostras = 20 ms estéreo @ 48 kHz em vez de `3840`) e pré-alocados buffers nos callbacks real-time `cpal`.
  - Canal de controle dedicado em `salinha-rtc` separado do tráfego de mídia (evitando descarte de `Close`/`AcceptAnswer`/`SetPaused`/`AddRemoteCandidate`) e descoberta STUN IPv4/IPv6 em paralelo.
  - Removido I/O síncrono de disco e clone do histórico de diagnóstico por frame no cliente Rust, além de upload de textura fora do `Mutex` de frame e coleta paralela de stats WebRTC no Electron.
  - Protocolo TS alinhado por code points e `broadcastToRoom` com serialização única por broadcast; visibilidade de falhas de sinalização/TURN e robustez do heartbeat no servidor Rust.
- **CI, Docker e espaço em disco**:
  - `ci.yml` com filtro `paths-ignore`, remoção de notas duplicadas em `release.yml`, `.dockerignore` enxuto e `strip = true` em release Rust.
  - Removido o keepalive agendado do GitHub Actions e adicionado `[profile.dev] debug = "line-tables-only"` + `npm run gc:rust` para evitar crescimento excessivo de `rust/target/`.

## v0.7.3

- **TURN embutido nos builds oficiais**: os releases passam a incluir servidores TURN configurados via `VITE_ICE_SERVERS`, permitindo conexão entre usuários atrás de CGNAT/NAT simétrico, que o STUN sozinho não atravessa.
- **Correção de interoperabilidade TURN no Windows (Rust)**: o atributo `REQUESTED-TRANSPORT` era codificado com o número do protocolo UDP no último byte; servidores estritos rejeitavam a alocação com erro 442. A codificação agora segue a RFC 8656 (protocolo no primeiro byte), verificada contra um servidor TURN real.
- **Serviço de sinalização sempre acordado**: workflow agendado a cada 10 min faz ping no `/healthz`, evitando o cold-start do plano Free após sala vazia.

## v0.7.2

- **Fim das quedas periódicas de sinalização em provedores free-tier**: os clientes enviam keep-alive a cada 4 min enquanto estão na sala, impedindo que serviços como o Render (plano Free) derrubem o WebSocket após ~15 min sem mensagens; o servidor ignora estados repetidos sem gerar broadcast.
- **Correção de conexão IPv6 no Windows (Rust)**: datagramas recebidos no socket IPv6 eram entregues ao ICE com destino `[::]:porta`, que o agente descartava — pares IPv6-only nunca conectavam. O destino agora é normalizado para o IP local da família, como já ocorria no IPv4.
- **Recuperação real de quedas de ICE**: a graça de 10s do estado `Disconnected` nunca expirava (o evento é emitido uma única vez), deixando a sessão morta pendurada para sempre. Agora a sessão é encerrada após a graça e o envio reinicia automaticamente, como no Electron.
- **Limpeza na reconexão da sinalização**: workers de decodificação, decodificadores de áudio e frames de `peerId`s antigos são descartados ao reentrar na sala, evitando threads órfãs acumuladas a cada reconexão.

## v0.7.1

- **Fim da presença "presa" na sala**: clientes não reentram sozinhos numa sala após quedas longas de sinalização — depois de 10 tentativas contíguas de reconexão (~2 min) o app desiste da reentrada, volta ao lobby com o aviso "Conexão com a sala perdida" e só volta se o usuário pedir (Electron e desktop Rust, mesma política).
- **Tombstone de sala encerrada (servidores TS e Rust)**: quando o último participante sai com **Sair da sala** (`leave-room` explícito), o código fica bloqueado por 10 minutos; tentativas de reentrar nesse período recebem o erro novo `ROOM_ENDED` ("A sala foi encerrada. Crie ou entre em outra sala.") e os clientes voltam ao lobby em vez de reconstruir a sala sozinhos. Quedas de conexão e troca de sala continuam liberando o código na hora (código fixo permanente segue funcionando após o TTL). Configurável por `endedRoomTtlMs` (TS) e `ended_room_ttl` (Rust).
- **Robustez do encerramento no cliente Rust**: `leave-room` enfileirado durante o backoff de reconexão agora encerra a task de sinalização na hora (antes era descartado em silêncio); threads de mídia do caminho de sair (captura/encode e decodificação) agora são aguardadas com teto de 5 s, para um hang de driver (WGC/WASAPI) não congelar o botão **Sair** nem deixar o processo vivo mantendo presença na sala.
- **Documentação**: seção de solução de problemas do README atualizada com o novo comportamento de reconexão e do código encerrado.

## v0.7.0

- **Aceleração de vídeo H.264 por hardware no Windows**: codificação e decodificação H.264 via Windows Media Foundation (MFT de hardware) com fallback automático para OpenH264 e opção persistente na interface (no lobby e no seletor de fontes) para desativar a aceleração de hardware em máquinas mais fracas ou GPUs instáveis.
- **TURN UDP sobre IPv6**: suporte a `REQUESTED-ADDRESS-FAMILY` (RFC 8656) em alocações TURN UDP com fallback gracioso para IPv4 quando o servidor não suporta IPv6.
- **Base de captura nativa Linux**: conversão de formato de pixels/stride e mapeamento de erros de portal para a futura captura PipeWire no Linux.
- **Organização interna**: modularização de `app.rs`, `session.rs` e `app_audio.rs` em submódulos coesos sem alteração de comportamento.

## v0.6.1

- **Layout do cliente Windows (Rust) em janelas estreitas**: a grade de transmissões não sobrepõe mais nome/estatísticas com o slider de volume e os botões do tile (as ações quebram para a segunda linha em larguras menores, com estatísticas compactas e nome truncado); o cabeçalho do preview local ocupa toda a largura do tile; e a barra de controles e a topbar envolvem o conteúdo em vez de cortar botões ao redimensionar a janela.

## v0.6.0

- **Paridade completa do cliente Windows (Rust) com o Electron**: lobby com histórico de servidores/salas, validações (URL `ws://` insegura, senha e código de sala) e fluxos **Criar e Transmitir** / **Entrar e Transmitir**; seletor de tela/janela em modal com abas, busca, miniaturas ao vivo e atalhos de teclado; botão **Transmitir de novo** usando a última fonte/qualidade/áudio; barra de participantes com estado (ao vivo/conectando/oculta), contadores, banner de reconexão da sinalização e diagnósticos também na tela inicial.
- **Rede mais resiliente no Windows**: conexões P2P de envio agora se recuperam de falhas de ICE (até 3 novas tentativas, como no Electron) em vez de caírem até a próxima transmissão; fechar a janela compartilhada encerra a transmissão com aviso em vez de congelar o estado "ao vivo".
- **TURN no cliente Rust**: além do `turn:` UDP/IPv4 com MD5, agora negocia MESSAGE-INTEGRITY-SHA256 (`PASSWORD-ALGORITHMS`, RFC 8489) com coturn modernos sem downgrade, suporta `turns:` sobre TLS/TCP e publica candidatos ICE dual-stack (host/srflx IPv4+IPv6).
- **Atualização e diagnóstico**: progresso do download da atualização, botão "Verificar atualização" e log em arquivo rotativo local para acompanhar problemas.
- **Limpeza**: removido o caminho Electron para Windows que não era mais distribuído (`dist:win`, instalador NSIS/portable e helper WASAPI C++); no Windows o app continua o executável portátil único em Rust.

## v0.5.3

- **Captura de tela/janela no Windows sem contorno do sistema**: desativada a borda que o Windows desenha ao redor do item capturado, quando suportado pelo sistema.
- **Atualização automática no cliente Windows (Rust)**: verifica novas versões, oferece baixar e instalar a atualização ao fechar o app e valida o SHA-256 do executável; também permite baixar manualmente.
- **Atualização inicial da v0.5.2 no Windows**: essa versão ainda não tem o verificador. Baixe a v0.5.3 manualmente uma vez; versões futuras poderão ser instaladas pelo app.
- **Avisos mais visíveis no Electron**: removida a borda ao redor da transmissão e destacado o aviso de nova versão; corrigida uma condição de corrida que podia escondê-lo.

## v0.5.2

- **Paridade Electron no cliente Windows (Rust)**: lives remotas voltam a abrir mutadas (50% ao desmutar), com preferência de volume/mute lembrada por participante; botão de tela cheia por tile e mini-janela PiP flutuante sempre no topo; áudio do sistema com exclusão automática de eco (Discord/Vesktop/BetterDiscord/Salinha) via fast path/mixer mode WASAPI.
- **TURN relay no cliente Rust**: suporte a `turn:` sobre UDP/IPv4 com credenciais long-term (`SALINHA_ICE_SERVERS`/`VITE_ICE_SERVERS` em runtime, mesmo JSON do Electron), com permission/channel-bind, refresh de alocação e fallback gracioso sem relay. `turns:` (TLS/TCP) e TURN só-IPv6 permanecem sem suporte.
- **Correções de interoperabilidade TURN**: MESSAGE-INTEGRITY segue o enquadramento RFC 8489, atributos após a fronteira autenticada são ignorados e respostas autenticadas (inclusive erros) sem integridade válida são rejeitadas. O cliente recusa explicitamente servidores com negociação `PASSWORD-ALGORITHMS` até suportar MESSAGE-INTEGRITY-SHA256, e tenta os próximos servidores TURN quando uma alocação falha.
- _Nota:_ sem `VITE_ICE_SERVERS` com TURN, NAT simétrico/CGNAT continua sem travessia no cliente nativo (igual ao Electron sem TURN).
- **Interface de sala**: passar o mouse sobre a contagem de participantes mostra os nomes; removido o contorno de destaque do stream focado.
- **Atualização do desktop Linux**: instalação manual agora só é aceita depois que o download estiver concluído; o download da atualização segue automático.

## v0.5.1

- **Correção de conexão `wss://` no cliente Rust**: habilitado o provedor criptográfico `ring` (+ `tls12`) no `rustls` antes de abrir o WebSocket de sinalização, corrigindo o travamento em _"Conectando ao servidor…"_ ao conectar em servidores públicos HTTPS/WSS (ex.: Render/Cloudflare).
- **Resiliência na tela inicial**: caso a tarefa de sinalização encerre inesperadamente, o estado volta imediatamente para desconectado exibindo o erro em vez de manter os botões bloqueados.
- **Builds de CI e Release mais rápidos**: cache de compilação Rust unificado em perfil `--release` entre a `master` e os builds de tag no GitHub Actions, eliminando recompilações duplicadas no Windows.

## v0.5.0

- **Desktop Windows reescrito em Rust nativo**: nova base nativa com `str0m` (WebRTC com descoberta STUN `srflx` para travessia NAT), `egui`/`wgpu`, captura de tela via Windows Graphics Capture e codecs H.264/Opus, entregue como executável único mais leve e rápido. Suporte a TURN relay no cliente Rust fica planejado para uma atualização seguinte.
- **Áudio isolado por aplicativo no Windows**: captura seletiva via WASAPI Process Loopback com seleção automática ao escolher uma janela e exclusão automática de eco (Discord, Vesktop e Salinha).
- **Notificações inferiores com auto-dismiss**: avisos como "Código da sala copiado!" e "Diagnóstico copiado!" agora desaparecem automaticamente após 3 segundos e podem ser fechados com um clique.
- **Servidor de sinalização em Rust (`salinha-signaling`)**: adotado no `Dockerfile` de deploy mantendo compatibilidade total de protocolo com a série `v0.3.x`.
- **Linux**: mantém o AppImage (Electron) na v0.5.0 enquanto a captura nativa PipeWire em Rust é finalizada.
- _Atualização a partir da v0.3.x no Windows:_ como a v0.5.0 passa a distribuir o executável único nativo (`Salinha-P2P-0.5.0-windows-x86_64.exe`) em vez do instalador NSIS Electron, usuários Windows da série `v0.3.x` devem baixar a nova versão manualmente.
- _Nota:_ o executável Windows continua sem assinatura de código (o Windows SmartScreen pode pedir confirmação na primeira execução).

## v0.3.7

- Correção ao iniciar ou trocar a transmissão já dentro de uma sala: clicar em **Iniciar Transmissão** voltou a atualizar o estado local de transmissão (exibindo a prévia, os controles de troca/parada e o indicador ao vivo), e falhas ao trocar de fonte voltam a reverter o estado corretamente.

## v0.3.6

- Abertura do AppImage no Linux voltou a ser rápida: o build deixou de usar `compression: "maximum"` (squashfs XZ com blocos de 1 MiB), que reduzia o download para ~102 MB mas fazia o app levar vários segundos a mais para carregar. O padrão (gzip) adiciona ~25 MB ao AppImage e mantém o script de build como estava até a 0.3.2.

## v0.3.5

- Correção do áudio do sistema no Linux: a captura seletiva ociosa (nenhum aplicativo tocando ou linkado) não é mais encerrada pelo watchdog após ~15s — os links do PipeWire são re-sincronizados e o áudio volta sozinho quando uma fonte aparece, sem precisar reiniciar a transmissão.
- Erro duplicado removido: o encerramento pelo watchdog não gera mais um segundo log "encerrou (código 1)" (o `pw-record` responde ao SIGTERM saindo com código 1).
- Sincronização de links mais robusta: se o nó de captura demora a aparecer ou o monitor `pw-link` cai, a criação de links continua por polling em vez de ser abandonada silenciosamente.

## v0.3.4

- Barra de menu padrão do Electron (File/Edit/View/Window) removida em todos os sistemas: a janela abre direto na interface do Salinha P2P, sem a faixa de menu no topo (Windows/Linux) nem na barra superior do sistema (macOS).
- Atalhos de edição preservados sem o menu: copiar, recortar, colar, selecionar tudo e desfazer/refazer (Cmd/Ctrl) continuam funcionando nos campos, assim como Cmd+Q para sair no macOS.

## v0.3.3

- Visual renovado: ícones nas ações, sistema de cores/estados consistente, foco de teclado visível em todos os controles, scrollbars discretas no tema escuro e respeito a `prefers-reduced-motion`.
- Lobby mais direto: senha da sala em campo único, código com rótulo e formato explicado, botões desabilitados até URL/código válidos, feedback do botão clicado ("Conectando…"/"Entrando…") e **Entrar e Transmitir** em um fluxo só.
- Seletor de tela/janela melhor: busca por nome, navegação por teclado (setas, Enter e duplo-clique confirmam), foco preso ao modal, escolha manual de áudio preservada ao trocar de fonte, resumo da seleção no rodapé e estados de carregamento/erro claros.
- Sala mais legível: grade que se ajusta à janela sem rolagem da página, contadores corretos de ao vivo/conectando/visíveis, chips de participantes com presença unificada (ao vivo, conectando, oculta) e restauração individual no estado "tudo oculto".
- Diagnóstico de conexão nos tiles: bitrate, fps, resolução, perda e jitter do recebimento; qualidade efetiva quando o envio é limitado pelo número de participantes; estado dos seus envios visível para quem transmite; banner de reconexão da sinalização com tentativa e próxima espera.
- Última tela transmitida lembrada: botão **Transmitir de novo** retransmite em um clique; prévia pausa sozinha quando a janela fica oculta.
- Desempenho: áudio com buffers pré-alocados e lotes maiores (menos eventos de IPC), janelas de envio limitadas desde o primeiro frame no Windows, menos trabalho repetido de `pw-dump`/`/proc` no Linux, instalador do Linux ~20% menor (102 MB) e release sem artefatos macOS por enquanto (build macOS desativado no CI).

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

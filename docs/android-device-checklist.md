# Android — checklist de estabilização em aparelho físico

Checklist da issue **SAL-16** (estabilizar o app Android após a v0.8.1). O que
não pôde ser validado em dispositivo real fica registrado como limitação
conhecida ao final.

## Como gerar o APK

```bash
cd android
# Debug (aceita ws:// para servidor local/emulador e LAN)
gradle assembleDebug
# Release (exige wss://; R8/minify ligados)
VITE_SIGNALING_URL=wss://seu-servidor gradle assembleRelease
```

- Emulador: `ws://10.0.2.2:8787` é o padrão do build de debug.
- Aparelho físico na mesma rede: use `ws://<ip-da-maquina>:8787` **apenas em
  debug**; em release o Android bloqueia tráfego não-TLS.
- `VITE_ICE_SERVERS` (JSON) embute STUN/TURN no build, como nos outros clientes.

## Checklist em aparelho físico (Android 8+ e 14/15)

### Abertura e lobby

- [ ] Abrir o app com o servidor fora do ar: erro claro, sem crash, sem travar a UI.
- [ ] Configurar servidor `wss://` e salvar; reabrir o app e confirmar persistência.
- [ ] Criar sala sem senha e com senha (4–64 caracteres).
- [ ] Entrar em sala por código digitado e por "colar".
- [ ] Validar código inválido (curto/longo/caracteres proibidos) e senha inválida.
- [ ] Salas recentes aparecem, entram na sala e são limitadas a 5.

### Assistir

- [ ] Entrar em sala de um transmissor (PC/Rust ou Electron): vídeo e áudio do
      transmissor tocam; tile "LIVE" aparece.
- [ ] Volume individual do participante funciona (0–100%).
- [ ] Ocultar/mostrar live para de decodificar e avisa o transmissor
      (`receiver-state`) sem interromper a sessão dos outros.
- [ ] Tela cheia, gesto de pinça/zoom e duplo toque para resetar.
- [ ] Trocar de stream em foco sem travar a decodificação.

### Transmitir

- [ ] Consentimento do MediaProjection aparece e a notificação do Foreground
      Service (`mediaProjection`) mostra "Parar".
- [ ] Enviar tela em retrato e em paisagem: o vídeo não sai esticado.
- [ ] Preset 480p/720p/1080p aplica e o vídeo continua fluido com 2–7 pessoas.
- [ ] Microfone opcional: pedir `RECORD_AUDIO`, transmitir com mic e confirmar
      áudio no outro lado; negar a permissão e confirmar que segue só com vídeo.
- [ ] "Parar" no app e "Parar" na notificação encerram a transmissão e o serviço.
- [ ] Girar o aparelho durante a transmissão (a captura acompanha, sem travar).
- [ ] Ir para segundo plano durante a transmissão: serviço continua, notificação
      permanece, e o vídeo remoto pausa/reassume ao voltar.
- [ ] Picture-in-Picture ao sair do app com live ativa; sair do PiP volta à sala.
- [ ] Sair da sala durante a transmissão: serviço e câmera/projeção encerram.
- [ ] Bloquear/desbloquear a tela; abrir outra live com o app em background.

### Reconexão e saída

- [ ] Derrubar a rede por ~5 s com a sala aberta: banner "Reconectando...", e ao
      voltar, áudio/vídeo e transmissão (se ativa) continuam.
- [ ] Reiniciar o servidor de sinalização: o app reentra sozinho (até 10
      tentativas, ~2 min); depois disso volta ao lobby com
      "Conexão com a sala perdida...".
- [ ] Receber `ROOM_ENDED` (último participante saiu e o código está bloqueado):
      volta ao lobby com a mensagem do servidor.
- [ ] Trocar Wi-Fi ↔ 4G durante a transmissão: o envio se recupera em até 3
      tentativas de ICE, sem precisar parar e transmitir de novo.
- [ ] Sair da sala: a presença some para os outros e o app não tenta reentrar.
- [ ] Fechar o app pela lista de recentes durante uma transmissão: nada fica
      capturando em segundo plano.

## Limitações conhecidas

- **Escopo de áudio**: o Android envia **apenas vídeo** da tela; não há captura
  de áudio do sistema (MediaProjection de áudio não é usado). O microfone é
  opcional e envia a voz do usuário; em background ele continua ativo porque o
  Foreground Service declara o tipo `microphone`, mas o cancelamento de eco de
  hardware está desligado (`JavaAudioDeviceModule`), então dois participantes
  com microfone ligado podem ouvir eco — prefira um lado só.
- **Uma transmissão por app**: só a tela do próprio aparelho é compartilhada;
  seleção de janela/aplicativo não existe no Android.
- **Reconexão de sinalização**: até 10 tentativas (~2 min), mesma política dos
  clientes Rust/Electron. Depois disso é preciso entrar de novo.
- **ICE**: quedas de rede geram até 3 reofertas por participante com 10 s de
  graça em `Disconnected`; se o peer instável continuar caindo, o tile "LIVE"
  pode ficar sem vídeo até a próxima negociação.
- **Sem renegociação sob demanda**: se a oferta de um transmissor se perder, o
  Android só reconecta quando o transmissor reofertar (parar/transmitir de novo
  ou recuperação de ICE).
- **PiP** depende do launcher/fabricante; alguns aparelhos recusam a entrada e o
  app permanece na tela normal (sem crash).
- **Build de release** exige `wss://`; `ws://` só funciona em debug.

## Diagnóstico rápido

```bash
adb logcat -s Salinha:* AndroidRuntime:E WebRTC:* \
  | grep -Ei "salinha|webrtc|fatal|exception"
adb shell dumpsys activity services com.salinha.p2p
adb shell dumpsys media_projection
```

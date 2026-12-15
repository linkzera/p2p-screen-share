# Matriz de interoperabilidade (SAL-25)

Escopo: cliente Rust (`salinha-rtc`, str0m) ↔ Android (libwebrtc) ↔ servidor TURN real.

| Cenário                                                                   | Cobertura                                 | Onde                                                                                                               |
| ------------------------------------------------------------------------- | ----------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Rust aceita offer no formato Android (H.264 + Opus, `sendonly`, SSRC/RTX) | Automatizada (CI)                         | `rust/crates/salinha-rtc/tests/interop_validation.rs` → `rust_rtc_accepts_android_shaped_offer_with_h264_and_opus` |
| Multistream (`streamPeerId`) + `receiver-state` pausa/retoma              | Automatizada (CI)                         | `interop_validation.rs` → `rust_peers_multistream_and_receiver_state_pause_resume`                                 |
| TURN UDP/TCP/IPv6, SHA-256 (RFC 8489), erros 401/403/438/440              | Automatizada (CI, servidor TURN simulado) | `rust/crates/salinha-rtc/src/turn.rs` (módulo `tests`)                                                             |
| TURN contra coturn real (alocação, credenciais erradas, relay)            | **Manual** (`#[ignore]`)                  | `rust/crates/salinha-rtc/tests/turn_coturn.rs`                                                                     |
| Android real ↔ desktop Rust (dispositivo físico)                          | **Não executado**                         | —                                                                                                                  |

## Execução manual contra coturn

Requer um coturn acessível com credenciais long-term (usar apenas credenciais descartáveis de teste):

```bash
SALINHA_TURN_TEST_USER=sal \
SALINHA_TURN_TEST_PASS=testpass \
SALINHA_TURN_TEST_URLS="turn:127.0.0.1:3478,turn:[::1]:3478" \
cargo test -p salinha-rtc --test turn_coturn -- --ignored --nocapture
```

## Decisões de comportamento TURN

- `401` autenticado → `TurnError::AuthFailed` (credencial inválida).
- `403` (Forbidden) **não** é tratado como falha de autenticação: vira `TurnError::ServerError(403)`, pois coturn o usa para política (ex.: IP de peer negado), não para credenciais.
- `438` (nonce obsoleto) segue o fluxo de retry existente.

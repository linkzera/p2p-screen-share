package com.salinha.p2p.signaling

import com.salinha.p2p.protocol.ClientMessage
import com.salinha.p2p.protocol.ProtocolCodec
import com.salinha.p2p.protocol.ServerMessage
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.net.URI
import java.util.concurrent.TimeUnit
import kotlin.math.min
import kotlin.math.pow
import kotlin.random.Random

data class ParsedSignalingUrl(
    val url: String,
    val hostname: String,
    val isSecure: Boolean,
    val isLocalhost: Boolean,
)

object SignalingUrlValidator {
    private const val MAX_URL_LENGTH = 512
    private val LOCALHOST_NAMES = setOf("localhost", "127.0.0.1", "::1", "10.0.2.2")

    private fun isLocalhostHostname(hostname: String): Boolean {
        val host = hostname.lowercase()
        return host in LOCALHOST_NAMES ||
            host.startsWith("127.") ||
            host.endsWith(".localhost") ||
            host.startsWith("192.168.") ||
            host.startsWith("10.")
    }

    fun parse(raw: String?): ParsedSignalingUrl? {
        if (raw == null) return null
        val trimmed = raw.trim()
        if (trimmed.isEmpty() || trimmed.length > MAX_URL_LENGTH) return null

        val uri = runCatching { URI(trimmed) }.getOrNull() ?: return null
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme != "ws" && scheme != "wss") return null
        val host = uri.host ?: return null
        if (!uri.userInfo.isNullOrEmpty()) return null

        val isLocal = isLocalhostHostname(host)
        return ParsedSignalingUrl(
            url = trimmed,
            hostname = host,
            isSecure = scheme == "wss" || isLocal,
            isLocalhost = isLocal,
        )
    }
}

enum class ConnectionState {
    DISCONNECTED,
    CONNECTING,
    CONNECTED,
    RECONNECTING,
}

/** Mesma política de reentrada automática dos clientes Rust/Electron. */
const val AUTO_REJOIN_MAX_ATTEMPTS = 10

/**
 * Depois de [AUTO_REJOIN_MAX_ATTEMPTS] tentativas contíguas dentro de uma sala,
 * desistimos de reentrar sozinhos e voltamos ao lobby em vez de manter a
 * presença "presa" numa sala morta.
 */
fun shouldGiveUpAutoRejoin(attempt: Int, inRoom: Boolean): Boolean =
    inRoom && attempt > AUTO_REJOIN_MAX_ATTEMPTS

sealed interface SignalingEvent {
    data object Connected : SignalingEvent
    data class Reconnecting(val attempt: Int, val delayMs: Long) : SignalingEvent
    data class Disconnected(val reason: String?) : SignalingEvent
    data class MessageReceived(val message: ServerMessage) : SignalingEvent
    data class TransportError(val message: String) : SignalingEvent
}

data class ActiveRoomSession(
    val roomCode: String,
    val displayName: String,
    val password: String?,
)

fun computeReconnectDelayMs(
    attempt: Int,
    baseDelayMs: Long = 1_000L,
    maxDelayMs: Long = 30_000L,
    jitterFraction: Double = 0.2,
    randomValue: Double = Random.nextDouble(),
): Long {
    val safeAttempt = attempt.coerceAtLeast(0).coerceAtMost(10)
    val exp = baseDelayMs * 2.0.pow(safeAttempt.toDouble())
    val capped = min(maxDelayMs.toDouble(), exp)
    val jitter = capped * jitterFraction * (randomValue * 2.0 - 1.0)
    return (capped + jitter).toLong().coerceAtLeast(250L)
}

class SignalingClient(
    private val httpClient: OkHttpClient = defaultOkHttpClient(),
    private val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
) {
    private val _connectionState = MutableStateFlow(ConnectionState.DISCONNECTED)
    val connectionState: StateFlow<ConnectionState> = _connectionState.asStateFlow()

    private val _events = MutableSharedFlow<SignalingEvent>(extraBufferCapacity = 64)
    val events: SharedFlow<SignalingEvent> = _events.asSharedFlow()

    @Volatile
    private var webSocket: WebSocket? = null

    @Volatile
    private var targetUrl: String? = null

    @Volatile
    private var manualClose = false

    @Volatile
    private var reconnectAttempt = 0

    @Volatile
    private var activeRoom: ActiveRoomSession? = null

    private var reconnectJob: Job? = null

    fun setActiveRoom(session: ActiveRoomSession?) {
        activeRoom = session
    }

    fun connect(rawUrl: String) {
        val parsed = SignalingUrlValidator.parse(rawUrl)
        if (parsed == null) {
            _events.tryEmit(SignalingEvent.TransportError("URL de sinalização inválida."))
            return
        }
        reconnectJob?.cancel()
        manualClose = false
        reconnectAttempt = 0
        targetUrl = parsed.url
        openSocket(parsed.url, isReconnect = false)
    }

    fun send(message: ClientMessage): Boolean {
        val ws = webSocket ?: return false
        val encoded = ProtocolCodec.serializeClientMessage(message)
        return ws.send(encoded)
    }

    fun disconnect() {
        manualClose = true
        activeRoom = null
        reconnectJob?.cancel()
        reconnectJob = null
        webSocket?.close(1000, "client-leave")
        webSocket = null
        _connectionState.value = ConnectionState.DISCONNECTED
    }

    private fun openSocket(url: String, isReconnect: Boolean) {
        webSocket?.cancel()
        _connectionState.value =
            if (isReconnect) ConnectionState.RECONNECTING else ConnectionState.CONNECTING

        val request = Request.Builder().url(url).build()
        webSocket = httpClient.newWebSocket(
            request,
            object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    if (this@SignalingClient.webSocket !== webSocket) return
                    reconnectAttempt = 0
                    _connectionState.value = ConnectionState.CONNECTED
                    _events.tryEmit(SignalingEvent.Connected)

                    if (isReconnect) {
                        activeRoom?.let { room ->
                            send(
                                ClientMessage.JoinRoom(
                                    roomCode = room.roomCode,
                                    displayName = room.displayName.ifBlank { null },
                                    password = room.password,
                                ),
                            )
                        }
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (this@SignalingClient.webSocket !== webSocket) return
                    val parsed = ProtocolCodec.parseServerMessage(text) ?: return
                    _events.tryEmit(SignalingEvent.MessageReceived(parsed))
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(code, reason)
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    if (this@SignalingClient.webSocket !== webSocket) return
                    this@SignalingClient.webSocket = null
                    handleDisconnect(reason.ifBlank { "Conexão encerrada ($code)" })
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    if (this@SignalingClient.webSocket !== webSocket) return
                    this@SignalingClient.webSocket = null
                    val detail = t.message ?: "Falha na conexão WebSocket"
                    _events.tryEmit(SignalingEvent.TransportError(detail))
                    handleDisconnect(detail)
                }
            },
        )
    }

    private fun handleDisconnect(reason: String?) {
        if (manualClose) {
            _connectionState.value = ConnectionState.DISCONNECTED
            _events.tryEmit(SignalingEvent.Disconnected(reason))
            return
        }
        val url = targetUrl
        if (url == null) {
            _connectionState.value = ConnectionState.DISCONNECTED
            _events.tryEmit(SignalingEvent.Disconnected(reason))
            return
        }
        val attempt = reconnectAttempt++
        val delayMs = computeReconnectDelayMs(attempt)
        _connectionState.value = ConnectionState.RECONNECTING
        _events.tryEmit(SignalingEvent.Reconnecting(attempt + 1, delayMs))

        reconnectJob?.cancel()
        reconnectJob = scope.launch {
            delay(delayMs)
            if (!manualClose) {
                openSocket(url, isReconnect = true)
            }
        }
    }

    companion object {
        fun defaultOkHttpClient(): OkHttpClient =
            OkHttpClient.Builder()
                .connectTimeout(10, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.MILLISECONDS)
                .pingInterval(20, TimeUnit.SECONDS)
                .build()
    }
}

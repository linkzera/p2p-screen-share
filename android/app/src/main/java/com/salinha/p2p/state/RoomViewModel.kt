package com.salinha.p2p.state

import android.app.Application
import android.content.Intent
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.salinha.p2p.media.ScreenShareService
import com.salinha.p2p.protocol.ClientMessage
import com.salinha.p2p.protocol.IceCandidatePayload
import com.salinha.p2p.protocol.PeerInfo
import com.salinha.p2p.protocol.ProtocolCodec
import com.salinha.p2p.protocol.ProtocolConstants
import com.salinha.p2p.protocol.ServerMessage
import com.salinha.p2p.protocol.SessionDescriptionPayload
import com.salinha.p2p.signaling.ActiveRoomSession
import com.salinha.p2p.signaling.ConnectionState
import com.salinha.p2p.signaling.SignalingClient
import com.salinha.p2p.signaling.SignalingEvent
import com.salinha.p2p.signaling.shouldGiveUpAutoRejoin
import com.salinha.p2p.webrtc.IceServersFetcher
import com.salinha.p2p.webrtc.MobileQualityPreset
import com.salinha.p2p.webrtc.RemoteStreamUi
import com.salinha.p2p.webrtc.WebRtcManager
import com.salinha.p2p.webrtc.WebRtcSignalingBridge
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.webrtc.EglBase

sealed interface RoomPasswordValidation {
    data class Valid(val password: String?) : RoomPasswordValidation
    data class Invalid(val message: String) : RoomPasswordValidation
}

fun validateRoomPassword(raw: String): RoomPasswordValidation {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return RoomPasswordValidation.Valid(null)
    if (trimmed.length < ProtocolConstants.MIN_ROOM_PASSWORD_LENGTH ||
        trimmed.length > ProtocolConstants.MAX_ROOM_PASSWORD_LENGTH
    ) {
        return RoomPasswordValidation.Invalid("Senha deve ter entre 4 e 64 caracteres.")
    }
    return RoomPasswordValidation.Valid(trimmed)
}

data class RoomUiState(
    val connectionState: ConnectionState = ConnectionState.DISCONNECTED,
    val roomCode: String? = null,
    val localPeerId: String? = null,
    val displayName: String = "",
    val peers: List<PeerInfo> = emptyList(),
    val remoteStreams: Map<String, RemoteStreamUi> = emptyMap(),
    val hiddenStreamIds: Set<String> = emptySet(),
    val focusedStreamPeerId: String? = null,
    val isLocalStreaming: Boolean = false,
    val isLocalCameraStreaming: Boolean = false,
    val isStartingStream: Boolean = false,
    val qualityPreset: MobileQualityPreset = MobileQualityPreset.P720_30,
    val errorMessage: String? = null,
    val recentRooms: List<String> = emptyList(),
    val signalingUrl: String = "",
)

class RoomViewModel(application: Application) : AndroidViewModel(application) {
    private val prefs = LocalPrefsStore(application)
    private val signaling = SignalingClient(scope = viewModelScope)

    private var rtcManager: WebRtcManager? = null
    private var rtcStreamsJob: Job? = null
    private var screenShareStartJob: Job? = null

    // A criação do PeerConnectionFactory/EglBase custa centenas de ms: nunca
    // roda na main. Enquanto inicializa, as mensagens de RTC ficam enfileiradas
    // e são executadas na ordem original.
    private var rtcInit: CompletableDeferred<WebRtcManager?>? = null
    private val pendingRtcActions = ArrayDeque<(WebRtcManager) -> Unit>()

    // Fluxos suprimidos (ocultos pelo usuário ou app em segundo plano) para não
    // decodificar vídeo à toa. Novos streams entram aqui quando criados.
    private val suppressedStreams = mutableSetOf<String>()
    private var backgroundPaused = false

    // Invalida callbacks de uma tentativa de transmissão já encerrada.
    private var streamStartToken = 0

    val eglBase: EglBase? get() = rtcManager?.eglBase

    private val _roomCode = MutableStateFlow<String?>(null)
    private val _localPeerId = MutableStateFlow<String?>(null)
    private val _displayName = MutableStateFlow(prefs.getDisplayName())
    private val _peers = MutableStateFlow<List<PeerInfo>>(emptyList())
    private val _remoteStreams = MutableStateFlow<Map<String, RemoteStreamUi>>(emptyMap())
    private val _hiddenIds = MutableStateFlow<Set<String>>(emptySet())
    private val _focusedId = MutableStateFlow<String?>(null)
    private val _isLocalStreaming = MutableStateFlow(false)
    private val _isLocalCameraStreaming = MutableStateFlow(false)
    private val _isStartingStream = MutableStateFlow(false)
    private val _quality = MutableStateFlow(MobileQualityPreset.P720_30)
    private val _error = MutableStateFlow<String?>(null)
    private val _recentRooms = MutableStateFlow(prefs.getRecentRooms())
    private val _signalingUrl = MutableStateFlow(prefs.getSignalingUrl())

    private var pendingAction: (() -> Unit)? = null
    private var pendingRoomPassword: String? = null

    val uiState: StateFlow<RoomUiState> = combine(
        signaling.connectionState,
        _roomCode,
        _localPeerId,
        _displayName,
        _peers,
        _remoteStreams,
        _hiddenIds,
        _focusedId,
        _isLocalStreaming,
        _isLocalCameraStreaming,
        _isStartingStream,
        _quality,
        _error,
        _recentRooms,
        _signalingUrl,
    ) { values ->
        @Suppress("UNCHECKED_CAST")
        RoomUiState(
            connectionState = values[0] as ConnectionState,
            roomCode = values[1] as String?,
            localPeerId = values[2] as String?,
            displayName = values[3] as String,
            peers = values[4] as List<PeerInfo>,
            remoteStreams = values[5] as Map<String, RemoteStreamUi>,
            hiddenStreamIds = values[6] as Set<String>,
            focusedStreamPeerId = values[7] as String?,
            isLocalStreaming = values[8] as Boolean,
            isLocalCameraStreaming = values[9] as Boolean,
            isStartingStream = values[10] as Boolean,
            qualityPreset = values[11] as MobileQualityPreset,
            errorMessage = values[12] as String?,
            recentRooms = values[13] as List<String>,
            signalingUrl = values[14] as String,
        )
    }.stateIn(viewModelScope, SharingStarted.Eagerly, RoomUiState())

    init {
        ScreenShareService.onStopRequested = {
            viewModelScope.launch { stopScreenShare() }
        }
        viewModelScope.launch {
            signaling.events.collect(::handleSignalingEvent)
        }
    }

    fun updateDisplayName(name: String) {
        _displayName.value = name
        prefs.saveDisplayName(name)
    }

    fun updateSignalingUrl(url: String) {
        prefs.saveSignalingUrl(url)
        _signalingUrl.value = prefs.getSignalingUrl()
    }

    fun clearError() {
        _error.value = null
    }

    fun createRoom(displayNameInput: String, passwordInput: String) {
        val sanitizedName = ProtocolCodec.sanitizeDisplayName(displayNameInput)
        val password = when (val check = validateRoomPassword(passwordInput)) {
            is RoomPasswordValidation.Valid -> check.password
            is RoomPasswordValidation.Invalid -> {
                _error.value = check.message
                return
            }
        }
        prefs.saveDisplayName(sanitizedName)
        _displayName.value = sanitizedName
        _error.value = null
        pendingRoomPassword = password

        connectAndRun {
            signaling.send(
                ClientMessage.CreateRoom(
                    displayName = sanitizedName.ifBlank { null },
                    password = password,
                ),
            )
        }
    }

    fun joinRoom(roomCodeInput: String, displayNameInput: String, passwordInput: String) {
        val code = ProtocolCodec.normalizeRoomCode(roomCodeInput)
        if (!ProtocolCodec.isValidRoomCode(code)) {
            _error.value = "Código de sala inválido (use 3 a 20 caracteres A-Z, 0-9, - ou _)."
            return
        }
        val sanitizedName = ProtocolCodec.sanitizeDisplayName(displayNameInput)
        val password = when (val check = validateRoomPassword(passwordInput)) {
            is RoomPasswordValidation.Valid -> check.password
            is RoomPasswordValidation.Invalid -> {
                _error.value = check.message
                return
            }
        }
        prefs.saveDisplayName(sanitizedName)
        _displayName.value = sanitizedName
        _error.value = null
        pendingRoomPassword = password

        connectAndRun {
            signaling.send(
                ClientMessage.JoinRoom(
                    roomCode = code,
                    displayName = sanitizedName.ifBlank { null },
                    password = password,
                ),
            )
        }
    }

    fun leaveRoom() {
        stopScreenShare()
        pendingAction = null
        pendingRoomPassword = null
        signaling.send(ClientMessage.LeaveRoom)
        signaling.disconnect()
        rtcManager?.closeAllSessions()
        suppressedStreams.clear()
        backgroundPaused = false
        _remoteStreams.value = emptyMap()
        _roomCode.value = null
        _localPeerId.value = null
        _peers.value = emptyList()
        _hiddenIds.value = emptySet()
        _focusedId.value = null
    }

    fun focusStream(streamPeerId: String?) {
        _focusedId.value = streamPeerId
    }

    fun setStreamVolume(streamPeerId: String, volume: Float) {
        rtcManager?.setInboundVolume(streamPeerId, volume)
    }

    fun toggleHideStream(streamPeerId: String) {
        val current = _hiddenIds.value
        _hiddenIds.value = if (streamPeerId in current) current - streamPeerId else current + streamPeerId
        applyInboundPolicy(_remoteStreams.value.keys)
    }

    fun setBackgroundVideoPaused(paused: Boolean) {
        if (backgroundPaused == paused) return
        backgroundPaused = paused
        applyInboundPolicy(_remoteStreams.value.keys)
    }

    /**
     * Aplica "não quero vídeo" (oculto pelo usuário ou app em segundo plano) a
     * todos os streams atuais e futuros, avisando só nas transições para não
     * inundar a sinalização.
     */
    private fun applyInboundPolicy(streamIds: Set<String>) {
        val manager = rtcManager ?: return
        val hidden = _hiddenIds.value
        streamIds.forEach { streamPeerId ->
            val suppress = streamPeerId in hidden || backgroundPaused
            if (suppress && suppressedStreams.add(streamPeerId)) {
                manager.setInboundVideoEnabled(streamPeerId, false)
                sendReceiverState(streamPeerId, receiving = false)
            } else if (!suppress && suppressedStreams.remove(streamPeerId)) {
                manager.setInboundVideoEnabled(streamPeerId, true)
                sendReceiverState(streamPeerId, receiving = true)
            }
        }
        suppressedStreams.retainAll(streamIds)
    }

    private fun sendReceiverState(streamPeerId: String, receiving: Boolean) {
        signaling.send(
            ClientMessage.ReceiverState(
                targetPeerId = streamPeerId,
                streamPeerId = streamPeerId,
                receiving = receiving,
            ),
        )
    }

    fun setQualityPreset(preset: MobileQualityPreset) {
        _quality.value = preset
    }

    fun startScreenShare(
        resultData: Intent,
        captureWidth: Int,
        captureHeight: Int,
        includeMicrophone: Boolean = false,
    ) {
        val myId = _localPeerId.value ?: return
        if (_isStartingStream.value || _isLocalStreaming.value) return
        _isStartingStream.value = true
        val token = ++streamStartToken
        screenShareStartJob?.cancel()
        screenShareStartJob = viewModelScope.launch {
            val manager = awaitRtcManager()
            if (manager == null) {
                _isStartingStream.value = false
                return@launch
            }
            val serviceReady = ScreenShareService.startAndAwaitForeground(
                getApplication(),
                includeMicrophone,
            )
            if (!serviceReady) {
                _isStartingStream.value = false
                _error.value = "Não foi possível iniciar o serviço de transmissão de tela."
                return@launch
            }
            if (_localPeerId.value != myId) {
                ScreenShareService.stop(getApplication())
                _isStartingStream.value = false
                return@launch
            }
            manager.startScreenShare(
                localPeerId = myId,
                mediaProjectionResultData = resultData,
                quality = _quality.value,
                includeMicrophone = includeMicrophone,
                captureWidth = captureWidth,
                captureHeight = captureHeight,
                targetPeerIds = _peers.value.map { it.peerId },
                onStarted = {
                    // Só anunciamos "ao vivo" depois que a captura começou de fato.
                    viewModelScope.launch {
                        if (token != streamStartToken) return@launch
                        _isStartingStream.value = false
                        _isLocalStreaming.value = true
                        signaling.send(ClientMessage.StreamState(isStreaming = true))
                    }
                },
                onProjectionStopped = {
                    viewModelScope.launch { stopScreenShare() }
                },
                onError = { err ->
                    viewModelScope.launch {
                        if (token != streamStartToken) return@launch
                        _error.value =
                            "Erro ao iniciar transmissão: ${err.message ?: err.javaClass.simpleName}"
                        // O serviço já pode estar de pé: stopScreenShare() cuida
                        // de _isStartingStream, serviço e captura em um só lugar.
                        stopScreenShare()
                    }
                },
            )
        }
    }

    fun startCameraShare() {
        val myId = _localPeerId.value ?: return
        if (_isStartingStream.value || _isLocalStreaming.value) return
        _isStartingStream.value = true
        val token = ++streamStartToken
        screenShareStartJob?.cancel()
        screenShareStartJob = viewModelScope.launch {
            val manager = awaitRtcManager()
            if (manager == null) {
                _isStartingStream.value = false
                return@launch
            }
            if (_localPeerId.value != myId || token != streamStartToken) {
                _isStartingStream.value = false
                return@launch
            }
            manager.startCameraShare(
                localPeerId = myId,
                quality = _quality.value,
                targetPeerIds = _peers.value.map { it.peerId },
                onStarted = {
                    viewModelScope.launch {
                        if (token != streamStartToken) return@launch
                        _isStartingStream.value = false
                        _isLocalStreaming.value = true
                        _isLocalCameraStreaming.value = true
                        signaling.send(ClientMessage.StreamState(isStreaming = true))
                    }
                },
                onError = { err ->
                    viewModelScope.launch {
                        if (token != streamStartToken) return@launch
                        _error.value = "Erro ao iniciar câmera: ${err.message ?: err.javaClass.simpleName}"
                        stopScreenShare()
                    }
                },
            )
        }
    }

    fun updateCaptureOrientation(width: Int, height: Int) {
        if (_isLocalStreaming.value) {
            rtcManager?.updateCaptureOrientation(width, height)
        }
    }

    fun stopScreenShare() {
        streamStartToken++
        val hadPendingStart = screenShareStartJob?.isActive == true || _isStartingStream.value
        screenShareStartJob?.cancel()
        screenShareStartJob = null
        _isStartingStream.value = false
        if (!_isLocalStreaming.value) {
            if (hadPendingStart) {
                // Um início em andamento pode já ter criado captura/sessões no
                // executor: desfaz tudo (a tarefa roda depois da de início) e
                // encerra o serviço antes que a projeção fique órfã.
                rtcManager?.stopScreenShare()
                ScreenShareService.stop(getApplication())
            }
            return
        }
        _isLocalStreaming.value = false
        _isLocalCameraStreaming.value = false
        rtcManager?.stopScreenShare()
        ScreenShareService.stop(getApplication())
        signaling.send(ClientMessage.StreamState(isStreaming = false))
    }

    fun switchCamera() {
        if (_isLocalCameraStreaming.value) rtcManager?.switchCamera()
    }

    override fun onCleared() {
        super.onCleared()
        screenShareStartJob?.cancel()
        rtcStreamsJob?.cancel()
        pendingRtcActions.clear()
        ScreenShareService.onStopRequested = null
        ScreenShareService.stop(getApplication())
        signaling.disconnect()
        rtcManager?.dispose()
        rtcManager = null
    }

    /**
     * Garante o `WebRtcManager` sem bloquear a main. Se já existir um init em
     * andamento, compartilha o mesmo resultado.
     */
    private fun ensureRtcManagerAsync(): CompletableDeferred<WebRtcManager?> {
        rtcManager?.let { return CompletableDeferred(it) }
        rtcInit?.let { return it }

        val deferred = CompletableDeferred<WebRtcManager?>()
        rtcInit = deferred
        viewModelScope.launch {
            val created = withContext(Dispatchers.Default) {
                runCatching { createRtcManager() }
            }
            if (!isActive) {
                // ViewModel encerrou durante a criação: não deixa a factory vazar.
                created.getOrNull()?.dispose()
                return@launch
            }
            rtcInit = null
            val manager = created.getOrNull()
            if (manager != null) {
                attachRtcManager(manager)
            } else {
                val err = created.exceptionOrNull()
                pendingRtcActions.clear()
                _error.value =
                    "Falha ao inicializar vídeo/áudio (WebRTC): ${err?.message ?: err?.javaClass?.simpleName ?: "erro desconhecido"}"
            }
            deferred.complete(manager)
        }
        return deferred
    }

    private suspend fun awaitRtcManager(): WebRtcManager? =
        rtcManager ?: ensureRtcManagerAsync().await()

    private fun withRtcManager(action: (WebRtcManager) -> Unit) {
        val existing = rtcManager
        if (existing != null) {
            action(existing)
            return
        }
        pendingRtcActions.addLast(action)
        ensureRtcManagerAsync()
    }

    private fun attachRtcManager(manager: WebRtcManager) {
        rtcManager = manager
        rtcStreamsJob?.cancel()
        rtcStreamsJob = viewModelScope.launch {
            manager.remoteStreams.collect { streams ->
                _remoteStreams.value = streams
                applyInboundPolicy(streams.keys)
            }
        }
        while (pendingRtcActions.isNotEmpty()) {
            pendingRtcActions.removeFirst().invoke(manager)
        }
    }

    private fun createRtcManager(): WebRtcManager =
        WebRtcManager(
            context = getApplication(),
            signalingBridge = object : WebRtcSignalingBridge {
                override fun sendOffer(
                    targetPeerId: String,
                    streamPeerId: String,
                    sdp: SessionDescriptionPayload,
                ) {
                    signaling.send(ClientMessage.Offer(targetPeerId, streamPeerId, sdp))
                }

                override fun sendAnswer(
                    targetPeerId: String,
                    streamPeerId: String,
                    sdp: SessionDescriptionPayload,
                ) {
                    signaling.send(ClientMessage.Answer(targetPeerId, streamPeerId, sdp))
                }

                override fun sendIceCandidate(
                    targetPeerId: String,
                    streamPeerId: String,
                    candidate: IceCandidatePayload,
                ) {
                    signaling.send(
                        ClientMessage.IceCandidate(targetPeerId, streamPeerId, candidate),
                    )
                }
            },
        )

    private fun connectAndRun(action: () -> Unit) {
        if (signaling.connectionState.value == ConnectionState.CONNECTED) {
            action()
        } else {
            pendingAction = action
            signaling.connect(_signalingUrl.value)
        }
    }

    private fun handleSignalingEvent(event: SignalingEvent) {
        when (event) {
            is SignalingEvent.Connected -> {
                viewModelScope.launch {
                    val iceJson = IceServersFetcher.fetchIceServersJson(_signalingUrl.value)
                    awaitRtcManager()?.updateIceServersFromJson(iceJson)
                    pendingAction?.invoke()
                    pendingAction = null
                }
            }

            is SignalingEvent.Reconnecting -> {
                if (_roomCode.value == null) return
                if (shouldGiveUpAutoRejoin(event.attempt, inRoom = true)) {
                    // Mesma política dos clientes Rust/Electron: não deixa a
                    // presença presa numa sala morta.
                    _error.value = "Conexão com a sala perdida. Entre novamente quando quiser."
                    leaveRoom()
                } else {
                    // Sessões P2P morreram junto com a sinalização; a captura
                    // continua e é reconectada quando a sala for reentrada.
                    rtcManager?.suspendSessions()
                    suppressedStreams.clear()
                    _remoteStreams.value = emptyMap()
                }
            }

            is SignalingEvent.TransportError -> {
                _error.value = event.message
            }

            is SignalingEvent.MessageReceived -> handleServerMessage(event.message)
            else -> Unit
        }
    }

    private fun handleServerMessage(msg: ServerMessage) {
        when (msg) {
            is ServerMessage.RoomCreated -> {
                ensureRtcManagerAsync()
                _roomCode.value = msg.roomCode
                _localPeerId.value = msg.peerId
                _peers.value = emptyList()
                prefs.addRecentRoom(msg.roomCode)
                _recentRooms.value = prefs.getRecentRooms()
                signaling.setActiveRoom(
                    ActiveRoomSession(msg.roomCode, msg.displayName, pendingRoomPassword),
                )
            }

            is ServerMessage.RoomJoined -> {
                val rejoined = _roomCode.value != null
                ensureRtcManagerAsync()
                _roomCode.value = msg.roomCode
                _localPeerId.value = msg.peerId
                _peers.value = msg.peers
                prefs.addRecentRoom(msg.roomCode)
                _recentRooms.value = prefs.getRecentRooms()
                signaling.setActiveRoom(
                    ActiveRoomSession(msg.roomCode, msg.displayName, pendingRoomPassword),
                )
                if (rejoined) {
                    // A reentrada gera um peerId novo: as sessões antigas são
                    // inúteis. Recria o envio e reanuncia a live.
                    suppressedStreams.clear()
                    _remoteStreams.value = emptyMap()
                    when {
                        // Início ainda em andamento: a captura foi pedida com o
                        // peerId antigo e o servidor recusaria as ofertas
                        // (INVALID_STREAM_PEER). Cancela; o usuário pede de novo.
                        _isStartingStream.value -> stopScreenShare()

                        _isLocalStreaming.value -> {
                            rtcManager?.restartOutbound(
                                localPeerId = msg.peerId,
                                targetPeerIds = msg.peers.map { it.peerId },
                            )
                            signaling.send(ClientMessage.StreamState(isStreaming = true))
                        }
                    }
                    _focusedId.value = _focusedId.value
                        ?.takeIf { id -> msg.peers.any { it.peerId == id && it.isStreaming } }
                }
                val firstStreamer = msg.peers.firstOrNull { it.isStreaming }?.peerId
                if (_focusedId.value == null && firstStreamer != null) {
                    _focusedId.value = firstStreamer
                }
            }

            is ServerMessage.PeerJoined -> {
                _peers.value = _peers.value.filterNot { it.peerId == msg.peer.peerId } + msg.peer
                if (_isLocalStreaming.value) {
                    rtcManager?.addOutboundPeer(msg.peer.peerId)
                }
            }

            is ServerMessage.PeerLeft -> {
                _peers.value = _peers.value.filterNot { it.peerId == msg.peerId }
                suppressedStreams.remove(msg.peerId)
                rtcManager?.closeInbound(msg.peerId)
                rtcManager?.removeOutboundPeer(msg.peerId)
                if (_focusedId.value == msg.peerId) {
                    _focusedId.value = _peers.value.firstOrNull { it.isStreaming }?.peerId
                }
            }

            is ServerMessage.PeerStreamState -> {
                _peers.value = _peers.value.map {
                    if (it.peerId == msg.peerId) it.copy(isStreaming = msg.isStreaming) else it
                }
                if (!msg.isStreaming) {
                    suppressedStreams.remove(msg.peerId)
                    rtcManager?.closeInbound(msg.peerId)
                    if (_focusedId.value == msg.peerId) {
                        _focusedId.value = _peers.value.firstOrNull { it.isStreaming }?.peerId
                    }
                } else if (_focusedId.value == null) {
                    _focusedId.value = msg.peerId
                }
            }

            is ServerMessage.ReceiverState -> {
                rtcManager?.handleReceiverState(msg.fromPeerId, msg.streamPeerId, msg.receiving)
            }

            is ServerMessage.Offer -> {
                withRtcManager { it.handleOffer(msg.fromPeerId, msg.streamPeerId, msg.sdp) }
            }

            is ServerMessage.Answer -> {
                withRtcManager { it.handleAnswer(msg.fromPeerId, msg.streamPeerId, msg.sdp) }
            }

            is ServerMessage.IceCandidate -> {
                withRtcManager {
                    it.handleRemoteIceCandidate(msg.fromPeerId, msg.streamPeerId, msg.candidate)
                }
            }

            is ServerMessage.Error -> {
                _error.value = msg.message
                if (msg.code == "ROOM_ENDED") {
                    leaveRoom()
                }
            }
        }
    }
}

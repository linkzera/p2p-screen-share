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
import com.salinha.p2p.webrtc.MobileQualityPreset
import com.salinha.p2p.webrtc.RemoteStreamUi
import com.salinha.p2p.webrtc.WebRtcManager
import com.salinha.p2p.webrtc.WebRtcSignalingBridge
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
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
            qualityPreset = values[10] as MobileQualityPreset,
            errorMessage = values[11] as String?,
            recentRooms = values[12] as List<String>,
            signalingUrl = values[13] as String,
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
        val nowHidden = streamPeerId !in current
        _hiddenIds.value = if (nowHidden) current + streamPeerId else current - streamPeerId
        rtcManager?.setInboundVideoEnabled(streamPeerId, !nowHidden)
        signaling.send(
            ClientMessage.ReceiverState(
                targetPeerId = streamPeerId,
                streamPeerId = streamPeerId,
                receiving = !nowHidden,
            ),
        )
    }

    fun setBackgroundVideoPaused(paused: Boolean) {
        val hidden = _hiddenIds.value
        val manager = rtcManager ?: return
        manager.remoteStreams.value.keys.forEach { streamPeerId ->
            if (streamPeerId !in hidden) {
                manager.setInboundVideoEnabled(streamPeerId, !paused)
                signaling.send(
                    ClientMessage.ReceiverState(
                        targetPeerId = streamPeerId,
                        streamPeerId = streamPeerId,
                        receiving = !paused,
                    ),
                )
            }
        }
    }

    fun setQualityPreset(preset: MobileQualityPreset) {
        _quality.value = preset
    }

    fun startScreenShare(resultData: Intent, includeMicrophone: Boolean = false) {
        startStreaming(camera = false, resultData = resultData, includeMicrophone = includeMicrophone)
    }

    fun startCameraShare() {
        val myId = _localPeerId.value ?: return
        val manager = ensureRtcManager() ?: return
        screenShareStartJob?.cancel()
        screenShareStartJob = viewModelScope.launch {
            _isLocalCameraStreaming.value = true
            _isLocalStreaming.value = true
            signaling.send(ClientMessage.StreamState(isStreaming = true))
            manager.startCameraShare(myId, _quality.value, _peers.value.map { it.peerId }) { err ->
                viewModelScope.launch {
                    _error.value = "Erro ao iniciar câmera: ${err.message ?: err.javaClass.simpleName}"
                    stopScreenShare()
                }
            }
        }
    }

    private fun startStreaming(camera: Boolean, resultData: Intent, includeMicrophone: Boolean) {
        val myId = _localPeerId.value ?: return
        val manager = ensureRtcManager() ?: return
        screenShareStartJob?.cancel()
        screenShareStartJob = viewModelScope.launch {
            val serviceReady = ScreenShareService.startAndAwaitForeground(getApplication())
            if (!serviceReady) {
                _error.value = "Não foi possível iniciar o serviço de transmissão de tela."
                return@launch
            }
            if (_localPeerId.value != myId) {
                ScreenShareService.stop(getApplication())
                return@launch
            }
            _isLocalStreaming.value = true
            _isLocalCameraStreaming.value = camera
            signaling.send(ClientMessage.StreamState(isStreaming = true))
            manager.startScreenShare(
                localPeerId = myId,
                mediaProjectionResultData = resultData,
                quality = _quality.value,
                includeMicrophone = includeMicrophone,
                targetPeerIds = _peers.value.map { it.peerId },
                onProjectionStopped = {
                    viewModelScope.launch { stopScreenShare() }
                },
                onError = { err ->
                    viewModelScope.launch {
                        _error.value =
                            "Erro ao iniciar transmissão: ${err.message ?: err.javaClass.simpleName}"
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
        val hadPendingStart = screenShareStartJob?.isActive == true
        screenShareStartJob?.cancel()
        screenShareStartJob = null
        if (!_isLocalStreaming.value) {
            if (hadPendingStart) {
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
        ScreenShareService.onStopRequested = null
        ScreenShareService.stop(getApplication())
        signaling.disconnect()
        rtcManager?.dispose()
        rtcManager = null
    }

    private fun ensureRtcManager(): WebRtcManager? {
        rtcManager?.let { return it }
        return runCatching {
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
        }.onSuccess { created ->
            rtcManager = created
            rtcStreamsJob?.cancel()
            rtcStreamsJob = viewModelScope.launch {
                created.remoteStreams.collect { streams ->
                    _remoteStreams.value = streams
                }
            }
        }.onFailure { err ->
            _error.value =
                "Falha ao inicializar vídeo/áudio (WebRTC): ${err.message ?: err.javaClass.simpleName}"
        }.getOrNull()
    }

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
                pendingAction?.invoke()
                pendingAction = null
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
                ensureRtcManager()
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
                ensureRtcManager()
                _roomCode.value = msg.roomCode
                _localPeerId.value = msg.peerId
                _peers.value = msg.peers
                prefs.addRecentRoom(msg.roomCode)
                _recentRooms.value = prefs.getRecentRooms()
                signaling.setActiveRoom(
                    ActiveRoomSession(msg.roomCode, msg.displayName, pendingRoomPassword),
                )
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
                ensureRtcManager()?.handleOffer(msg.fromPeerId, msg.streamPeerId, msg.sdp)
            }

            is ServerMessage.Answer -> {
                ensureRtcManager()?.handleAnswer(msg.fromPeerId, msg.streamPeerId, msg.sdp)
            }

            is ServerMessage.IceCandidate -> {
                ensureRtcManager()?.handleRemoteIceCandidate(
                    msg.fromPeerId,
                    msg.streamPeerId,
                    msg.candidate,
                )
            }

            is ServerMessage.Error -> {
                _error.value = msg.message
            }
        }
    }
}

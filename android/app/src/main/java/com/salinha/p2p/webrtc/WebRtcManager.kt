package com.salinha.p2p.webrtc

import android.content.Context
import android.content.Intent
import com.salinha.p2p.BuildConfig
import com.salinha.p2p.protocol.IceCandidatePayload
import com.salinha.p2p.protocol.SdpType
import com.salinha.p2p.protocol.SessionDescriptionPayload
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import org.webrtc.AudioSource
import org.webrtc.AudioTrack
import org.webrtc.DataChannel
import org.webrtc.DefaultVideoDecoderFactory
import org.webrtc.DefaultVideoEncoderFactory
import org.webrtc.EglBase
import org.webrtc.IceCandidate
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.MediaStreamTrack
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpReceiver
import org.webrtc.RtpSender
import org.webrtc.RtpTransceiver
import org.webrtc.ScreenCapturerAndroid
import org.webrtc.Camera2Enumerator
import org.webrtc.CameraVideoCapturer
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.SurfaceTextureHelper
import org.webrtc.VideoCapturer
import org.webrtc.VideoSource
import org.webrtc.VideoTrack
import org.webrtc.audio.JavaAudioDeviceModule
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

data class RemoteStreamUi(
    val streamPeerId: String,
    val videoTrack: VideoTrack?,
    val audioTrack: AudioTrack?,
    val volume: Float = 1.0f,
    val iceState: PeerConnection.IceConnectionState = PeerConnection.IceConnectionState.NEW,
)

interface WebRtcSignalingBridge {
    fun sendOffer(targetPeerId: String, streamPeerId: String, sdp: SessionDescriptionPayload)
    fun sendAnswer(targetPeerId: String, streamPeerId: String, sdp: SessionDescriptionPayload)
    fun sendIceCandidate(targetPeerId: String, streamPeerId: String, candidate: IceCandidatePayload)
}

class WebRtcManager(
    context: Context,
    private val signalingBridge: WebRtcSignalingBridge,
) {
    private val appContext = context.applicationContext
    private val executor: ScheduledExecutorService = Executors.newSingleThreadScheduledExecutor()
    val eglBase: EglBase

    @Volatile
    private var disposed = false

    @Volatile
    private var iceServers: List<PeerConnection.IceServer> =
        IceServersConfig.parse(BuildConfig.DEFAULT_ICE_SERVERS_JSON)

    fun updateIceServersFromJson(rawJson: String?) {
        if (rawJson.isNullOrBlank()) return
        val parsed = IceServersConfig.parse(rawJson)
        if (parsed.isNotEmpty()) {
            iceServers = parsed
        }
    }

    private val peerConnectionFactory: PeerConnectionFactory

    private data class InboundSession(
        val fromPeerId: String,
        val streamPeerId: String,
        val peerConnection: PeerConnection,
        var remoteDescriptionSet: Boolean = false,
        val pendingCandidates: MutableList<IceCandidate> = mutableListOf(),
        var videoTrack: VideoTrack? = null,
        var audioTrack: AudioTrack? = null,
        var volume: Float = 1.0f,
        var iceState: PeerConnection.IceConnectionState = PeerConnection.IceConnectionState.NEW,
    )

    private data class OutboundSession(
        val targetPeerId: String,
        val streamPeerId: String,
        val peerConnection: PeerConnection,
        var remoteDescriptionSet: Boolean = false,
        val pendingCandidates: MutableList<IceCandidate> = mutableListOf(),
        var videoSender: RtpSender? = null,
        var iceState: PeerConnection.IceConnectionState = PeerConnection.IceConnectionState.NEW,
        var disconnectCheckScheduled: Boolean = false,
    )

    private val inboundSessions = mutableMapOf<String, InboundSession>()
    private val outboundSessions = mutableMapOf<String, OutboundSession>()
    private val outboundRetries = mutableMapOf<String, Int>()

    // Tíquetes por participante: um retry agendado para um peer que já saiu da
    // sala não pode recriar a sessão depois.
    private val outboundRetryTickets = mutableMapOf<String, Long>()
    private var retryTicketSeq = 0L

    private var localVideoCapturer: VideoCapturer? = null
    private var surfaceTextureHelper: SurfaceTextureHelper? = null
    private var localVideoSource: VideoSource? = null
    private var localVideoTrack: VideoTrack? = null
    private var localAudioSource: AudioSource? = null
    private var localAudioTrack: AudioTrack? = null
    private var localPeerId: String? = null
    private var currentQuality: MobileQualityPreset = MobileQualityPreset.P720_30
    private var projectionGeneration = 0L

    private val _remoteStreams = MutableStateFlow<Map<String, RemoteStreamUi>>(emptyMap())
    val remoteStreams: StateFlow<Map<String, RemoteStreamUi>> = _remoteStreams.asStateFlow()

    init {
        ensureFactoryInitialized(appContext)
        val createdEglBase = EglBase.create()
        try {
            val audioModule = JavaAudioDeviceModule.builder(appContext)
                .setUseHardwareAcousticEchoCanceler(false)
                .setUseHardwareNoiseSuppressor(false)
                .createAudioDeviceModule()

            val encoderFactory = DefaultVideoEncoderFactory(createdEglBase.eglBaseContext, true, true)
            val decoderFactory = DefaultVideoDecoderFactory(createdEglBase.eglBaseContext)

            peerConnectionFactory = try {
                PeerConnectionFactory.builder()
                    .setAudioDeviceModule(audioModule)
                    .setVideoEncoderFactory(encoderFactory)
                    .setVideoDecoderFactory(decoderFactory)
                    .createPeerConnectionFactory()
            } finally {
                audioModule.release()
            }
            eglBase = createdEglBase
        } catch (t: Throwable) {
            runCatching { createdEglBase.release() }
            runCatching { executor.shutdownNow() }
            throw t
        }
    }

    fun handleOffer(fromPeerId: String, streamPeerId: String, payload: SessionDescriptionPayload) {
        executor.execute {
            if (disposed) return@execute
            inboundSessions.remove(streamPeerId)?.peerConnection?.let { runCatching { it.dispose() } }

            val rtcConfig = PeerConnection.RTCConfiguration(iceServers).apply {
                sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
                continualGatheringPolicy = PeerConnection.ContinualGatheringPolicy.GATHER_CONTINUALLY
            }

            lateinit var session: InboundSession
            val pc = peerConnectionFactory.createPeerConnection(
                rtcConfig,
                object : SimplePeerConnectionObserver() {
                    override fun onIceCandidate(candidate: IceCandidate) {
                        executor.execute {
                            // Ignora candidatos de uma sessão já substituída/removida.
                            if (inboundSessions[streamPeerId] !== session) return@execute
                            signalingBridge.sendIceCandidate(
                                targetPeerId = fromPeerId,
                                streamPeerId = streamPeerId,
                                candidate = IceCandidatePayload(
                                    candidate = candidate.sdp,
                                    sdpMid = candidate.sdpMid,
                                    sdpMLineIndex = candidate.sdpMLineIndex,
                                ),
                            )
                        }
                    }

                    override fun onIceConnectionChange(newState: PeerConnection.IceConnectionState) {
                        executor.execute {
                            if (inboundSessions[streamPeerId] !== session) return@execute
                            session.iceState = newState
                            when (newState) {
                                PeerConnection.IceConnectionState.FAILED,
                                PeerConnection.IceConnectionState.CLOSED,
                                -> {
                                    // Sessão morta: libera os recursos e some do player.
                                    inboundSessions.remove(streamPeerId)
                                    runCatching { session.peerConnection.dispose() }
                                }

                                else -> Unit
                            }
                            publishInboundState()
                        }
                    }

                    override fun onTrack(transceiver: RtpTransceiver) {
                        val track = transceiver.receiver.track() ?: return
                        executor.execute {
                            if (inboundSessions[streamPeerId] !== session) return@execute
                            when (track) {
                                is VideoTrack -> session.videoTrack = track
                                is AudioTrack -> {
                                    track.setVolume(session.volume.toDouble())
                                    session.audioTrack = track
                                }
                            }
                            publishInboundState()
                        }
                    }
                },
            ) ?: return@execute

            session = InboundSession(
                fromPeerId = fromPeerId,
                streamPeerId = streamPeerId,
                peerConnection = pc,
            )
            inboundSessions[streamPeerId] = session

            val preferredSdp = SdpH264Helper.preferH264(payload.sdp)
            val remoteDesc = SessionDescription(SessionDescription.Type.OFFER, preferredSdp)
            pc.setRemoteDescription(
                SimpleSdpObserver(
                    onSuccess = {
                        executor.execute {
                            if (inboundSessions[streamPeerId] !== session) return@execute
                            session.remoteDescriptionSet = true
                            flushPendingCandidates(pc, session.pendingCandidates)
                            pc.createAnswer(
                                SimpleSdpObserver(
                                    onCreateSuccess = { answerDesc ->
                                        val h264Answer = SessionDescription(
                                            answerDesc.type,
                                            SdpH264Helper.preferH264(answerDesc.description),
                                        )
                                        pc.setLocalDescription(
                                            SimpleSdpObserver(
                                                onSuccess = {
                                                    if (inboundSessions[streamPeerId] === session) {
                                                        signalingBridge.sendAnswer(
                                                            targetPeerId = fromPeerId,
                                                            streamPeerId = streamPeerId,
                                                            sdp = SessionDescriptionPayload(
                                                                type = SdpType.ANSWER,
                                                                sdp = h264Answer.description,
                                                            ),
                                                        )
                                                    }
                                                },
                                            ),
                                            h264Answer,
                                        )
                                    },
                                ),
                                MediaConstraints(),
                            )
                        }
                    },
                ),
                remoteDesc,
            )
        }
    }

    fun handleAnswer(fromPeerId: String, streamPeerId: String, payload: SessionDescriptionPayload) {
        executor.execute {
            val session = outboundSessions[fromPeerId] ?: return@execute
            if (session.streamPeerId != streamPeerId) return@execute
            // Resposta de uma negociação já substituída: aplicar aqui quebraria
            // a sessão nova (mesmas chaves), então só aceitamos a resposta da
            // oferta atual.
            if (session.remoteDescriptionSet) return@execute
            if (session.peerConnection.signalingState() != PeerConnection.SignalingState.HAVE_LOCAL_OFFER) {
                return@execute
            }

            val remoteDesc = SessionDescription(
                SessionDescription.Type.ANSWER,
                SdpH264Helper.preferH264(payload.sdp),
            )
            session.peerConnection.setRemoteDescription(
                SimpleSdpObserver(
                    onSuccess = {
                        executor.execute {
                            session.remoteDescriptionSet = true
                            flushPendingCandidates(session.peerConnection, session.pendingCandidates)
                        }
                    },
                ),
                remoteDesc,
            )
        }
    }

    fun handleRemoteIceCandidate(
        fromPeerId: String,
        streamPeerId: String,
        candidate: IceCandidatePayload,
    ) {
        executor.execute {
            val rtcCandidate = IceCandidate(
                candidate.sdpMid ?: "",
                candidate.sdpMLineIndex ?: 0,
                candidate.candidate,
            )
            val inbound = inboundSessions[streamPeerId]
            if (inbound != null && inbound.fromPeerId == fromPeerId) {
                if (inbound.remoteDescriptionSet) {
                    inbound.peerConnection.addIceCandidate(rtcCandidate)
                } else {
                    inbound.pendingCandidates += rtcCandidate
                }
                return@execute
            }

            val outbound = outboundSessions[fromPeerId]
            if (outbound != null && outbound.streamPeerId == streamPeerId) {
                if (outbound.remoteDescriptionSet) {
                    outbound.peerConnection.addIceCandidate(rtcCandidate)
                } else {
                    outbound.pendingCandidates += rtcCandidate
                }
            }
        }
    }

    fun setInboundVolume(streamPeerId: String, volume: Float) {
        executor.execute {
            val clamped = volume.coerceIn(0f, 1f)
            val session = inboundSessions[streamPeerId] ?: return@execute
            session.volume = clamped
            session.audioTrack?.setVolume(clamped.toDouble())
            publishInboundState()
        }
    }

    fun setInboundVideoEnabled(streamPeerId: String, enabled: Boolean) {
        executor.execute {
            val session = inboundSessions[streamPeerId] ?: return@execute
            session.videoTrack?.setEnabled(enabled)
        }
    }

    fun closeInbound(streamPeerId: String) {
        executor.execute {
            inboundSessions.remove(streamPeerId)?.peerConnection?.let { runCatching { it.dispose() } }
            publishInboundState()
        }
    }

    fun startScreenShare(
        localPeerId: String,
        mediaProjectionResultData: Intent,
        quality: MobileQualityPreset,
        includeMicrophone: Boolean,
        captureWidth: Int,
        captureHeight: Int,
        targetPeerIds: List<String>,
        onStarted: () -> Unit = {},
        onProjectionStopped: () -> Unit,
        onError: (Throwable) -> Unit = {},
    ) {
        startVideoShare(
            localPeerId = localPeerId,
            quality = quality,
            includeMicrophone = includeMicrophone,
            captureWidth = captureWidth,
            captureHeight = captureHeight,
            targetPeerIds = targetPeerIds,
            onStarted = onStarted,
            onCaptureStopped = onProjectionStopped,
            onError = onError,
        ) { onStopped ->
            ScreenCapturerAndroid(
                mediaProjectionResultData,
                object : android.media.projection.MediaProjection.Callback() {
                    override fun onStop() = onStopped()
                },
            )
        }
    }

    fun startCameraShare(
        localPeerId: String,
        quality: MobileQualityPreset,
        targetPeerIds: List<String>,
        onStarted: () -> Unit = {},
        onError: (Throwable) -> Unit = {},
    ) {
        startVideoShare(
            localPeerId = localPeerId,
            quality = quality,
            includeMicrophone = false,
            captureWidth = quality.width,
            captureHeight = quality.height,
            targetPeerIds = targetPeerIds,
            onStarted = onStarted,
            onCaptureStopped = {},
            onError = onError,
        ) { _ ->
            val enumerator = Camera2Enumerator(appContext)
            val names = enumerator.deviceNames
            val cameraName = names.firstOrNull(enumerator::isFrontFacing)
                ?: names.firstOrNull(enumerator::isBackFacing)
                ?: throw IllegalStateException("Nenhuma câmera disponível neste dispositivo.")
            enumerator.createCapturer(cameraName, null)
                ?: throw IllegalStateException("Não foi possível iniciar a câmera.")
        }
    }

    private fun startVideoShare(
        localPeerId: String,
        quality: MobileQualityPreset,
        includeMicrophone: Boolean,
        captureWidth: Int,
        captureHeight: Int,
        targetPeerIds: List<String>,
        onStarted: () -> Unit,
        onCaptureStopped: () -> Unit,
        onError: (Throwable) -> Unit,
        createCapturer: (onStopped: () -> Unit) -> VideoCapturer,
    ) {
        executor.execute {
            if (disposed) return@execute
            try {
                stopScreenShareInternal()
                this.localPeerId = localPeerId
                this.currentQuality = quality
                val projectionGeneration = ++this.projectionGeneration

                val capturer = createCapturer {
                    // Só a captura ativa pode encerrar a transmissão; callback
                    // atrasado de uma captura anterior não pode derrubar a nova.
                    if (projectionGeneration == this@WebRtcManager.projectionGeneration) {
                        onCaptureStopped()
                    }
                }
                val helper = SurfaceTextureHelper.create("SalinhaScreenCapture", eglBase.eglBaseContext)
                val videoSource = peerConnectionFactory.createVideoSource(true)
                localVideoCapturer = capturer
                surfaceTextureHelper = helper
                localVideoSource = videoSource

                capturer.initialize(helper, appContext, videoSource.capturerObserver)
                capturer.startCapture(captureWidth, captureHeight, quality.fps)

                val videoTrack = peerConnectionFactory.createVideoTrack("salinha_video_$localPeerId", videoSource)
                videoTrack.setEnabled(true)
                localVideoTrack = videoTrack

                if (includeMicrophone) {
                    val audioConstraints = MediaConstraints().apply {
                        mandatory.add(MediaConstraints.KeyValuePair("googEchoCancellation", "true"))
                        mandatory.add(MediaConstraints.KeyValuePair("googNoiseSuppression", "true"))
                    }
                    val audioSource = peerConnectionFactory.createAudioSource(audioConstraints)
                    val audioTrack = peerConnectionFactory.createAudioTrack("salinha_audio_$localPeerId", audioSource)
                    audioTrack.setEnabled(true)
                    localAudioSource = audioSource
                    localAudioTrack = audioTrack
                }

                targetPeerIds.forEach { targetId ->
                    createOutboundSession(localPeerId, targetId)
                }
                onStarted()
            } catch (t: Throwable) {
                stopScreenShareInternal()
                onError(t)
            }
        }
    }

    fun switchCamera() {
        executor.execute {
            (localVideoCapturer as? CameraVideoCapturer)?.switchCamera(null)
        }
    }

    fun updateCaptureOrientation(width: Int, height: Int) {
        executor.execute {
            val capturer = localVideoCapturer ?: return@execute
            runCatching {
                capturer.changeCaptureFormat(width, height, currentQuality.fps)
            }
        }
    }

    fun addOutboundPeer(targetPeerId: String) {
        executor.execute {
            val myId = localPeerId ?: return@execute
            if (localVideoTrack == null) return@execute
            if (!outboundSessions.containsKey(targetPeerId)) {
                createOutboundSession(myId, targetPeerId)
                reapplyOutboundEncodings()
            }
        }
    }

    fun removeOutboundPeer(targetPeerId: String) {
        executor.execute {
            outboundSessions.remove(targetPeerId)?.peerConnection?.let { runCatching { it.dispose() } }
            outboundRetries.remove(targetPeerId)
            outboundRetryTickets.remove(targetPeerId)
            reapplyOutboundEncodings()
        }
    }

    fun handleReceiverState(fromPeerId: String, streamPeerId: String, receiving: Boolean) {
        executor.execute {
            val session = outboundSessions[fromPeerId] ?: return@execute
            if (session.streamPeerId != streamPeerId) return@execute
            val sender = session.videoSender ?: return@execute
            val params = sender.parameters
            params.encodings.forEach { it.active = receiving }
            sender.parameters = params
        }
    }

    fun stopScreenShare() {
        executor.execute {
            stopScreenShareInternal()
        }
    }

    /**
     * Encerra todas as sessões P2P mas mantém captura e tracks locais.
     * Usado quando a sinalização cai: na reentrada tudo é recriado com o novo
     * `peerId`, sem reiniciar o MediaProjection (o token só vale uma vez).
     */
    fun suspendSessions() {
        executor.execute {
            disposeInboundSessions()
            disposeOutboundSessions()
            outboundRetries.clear()
            publishInboundState()
        }
    }

    /** Recria as sessões de envio após reentrar na sala com um novo `peerId`. */
    fun restartOutbound(localPeerId: String, targetPeerIds: List<String>) {
        executor.execute {
            if (disposed) return@execute
            this.localPeerId = localPeerId
            if (localVideoTrack == null) return@execute
            disposeOutboundSessions()
            outboundRetries.clear()
            targetPeerIds.forEach { createOutboundSession(localPeerId, it) }
            reapplyOutboundEncodings()
        }
    }

    fun closeAllSessions() {
        executor.execute {
            stopScreenShareInternal()
            disposeInboundSessions()
            outboundRetries.clear()
            publishInboundState()
        }
    }

    fun dispose() {
        if (disposed) return
        disposed = true
        executor.execute {
            stopScreenShareInternal()
            disposeInboundSessions()
            outboundRetries.clear()
            _remoteStreams.value = emptyMap()
            runCatching { peerConnectionFactory.dispose() }
            runCatching { eglBase.release() }
        }
        executor.shutdown()
    }

    private fun disposeInboundSessions() {
        inboundSessions.values.forEach { runCatching { it.peerConnection.dispose() } }
        inboundSessions.clear()
    }

    private fun disposeOutboundSessions() {
        outboundSessions.values.forEach { runCatching { it.peerConnection.dispose() } }
        outboundSessions.clear()
        outboundRetryTickets.clear()
    }

    private fun createOutboundSession(myPeerId: String, targetPeerId: String) {
        val videoTrack = localVideoTrack ?: return
        val rtcConfig = PeerConnection.RTCConfiguration(iceServers).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
            continualGatheringPolicy = PeerConnection.ContinualGatheringPolicy.GATHER_CONTINUALLY
        }

        lateinit var session: OutboundSession
        val pc = peerConnectionFactory.createPeerConnection(
            rtcConfig,
            object : SimplePeerConnectionObserver() {
                override fun onIceCandidate(candidate: IceCandidate) {
                    executor.execute {
                        if (outboundSessions[targetPeerId] !== session) return@execute
                        signalingBridge.sendIceCandidate(
                            targetPeerId = targetPeerId,
                            streamPeerId = myPeerId,
                            candidate = IceCandidatePayload(
                                candidate = candidate.sdp,
                                sdpMid = candidate.sdpMid,
                                sdpMLineIndex = candidate.sdpMLineIndex,
                            ),
                        )
                    }
                }

                override fun onIceConnectionChange(newState: PeerConnection.IceConnectionState) {
                    executor.execute {
                        handleOutboundIceState(session, newState)
                    }
                }
            },
        ) ?: return

        val videoTransceiver = pc.addTransceiver(
            videoTrack,
            RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY),
        )
        localAudioTrack?.let { audioTrack ->
            pc.addTransceiver(
                audioTrack,
                RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY),
            )
        }

        session = OutboundSession(
            targetPeerId = targetPeerId,
            streamPeerId = myPeerId,
            peerConnection = pc,
            videoSender = videoTransceiver.sender,
        )
        outboundSessions[targetPeerId] = session
        applyEncodingToSender(videoTransceiver.sender)

        pc.createOffer(
            SimpleSdpObserver(
                onCreateSuccess = { offerDesc ->
                    val h264Offer = SessionDescription(
                        offerDesc.type,
                        SdpH264Helper.preferH264(offerDesc.description),
                    )
                    pc.setLocalDescription(
                        SimpleSdpObserver(
                            onSuccess = {
                                if (outboundSessions[targetPeerId] === session) {
                                    signalingBridge.sendOffer(
                                        targetPeerId = targetPeerId,
                                        streamPeerId = myPeerId,
                                        sdp = SessionDescriptionPayload(
                                            type = SdpType.OFFER,
                                            sdp = h264Offer.description,
                                        ),
                                    )
                                }
                            },
                        ),
                        h264Offer,
                    )
                },
            ),
            MediaConstraints(),
        )
    }

    private fun reapplyOutboundEncodings() {
        outboundSessions.values.forEach { session ->
            session.videoSender?.let(::applyEncodingToSender)
        }
    }

    private fun applyEncodingToSender(sender: RtpSender) {
        val encoding = computeOutboundVideoEncoding(currentQuality, outboundSessions.size)
        val params = sender.parameters
        params.encodings.forEach { enc ->
            enc.maxBitrateBps = encoding.maxBitrateBps
            enc.maxFramerate = encoding.maxFramerate
            enc.scaleResolutionDownBy = encoding.scaleResolutionDownBy
        }
        sender.parameters = params
    }

    private fun stopScreenShareInternal() {
        // Invalida callbacks de projeção/captura antigos antes de descartá-los.
        projectionGeneration++
        disposeOutboundSessions()
        outboundRetries.clear()
        runCatching { localVideoCapturer?.stopCapture() }
        runCatching { localVideoCapturer?.dispose() }
        localVideoCapturer = null
        runCatching { surfaceTextureHelper?.dispose() }
        surfaceTextureHelper = null
        runCatching { localVideoTrack?.dispose() }
        localVideoTrack = null
        runCatching { localVideoSource?.dispose() }
        localVideoSource = null
        runCatching { localAudioTrack?.dispose() }
        localAudioTrack = null
        runCatching { localAudioSource?.dispose() }
        localAudioSource = null
        localPeerId = null
    }

    /**
     * Recuperação de ICE no envio: `Disconnected` ganha uma janela de graça
     * (trocas de Wi-Fi/4G costumam se resolver sozinhas) e `Failed` recria a
     * sessão com uma nova oferta, até [MAX_OUTBOUND_ICE_RETRIES] vezes.
     */
    private fun handleOutboundIceState(
        session: OutboundSession,
        newState: PeerConnection.IceConnectionState,
    ) {
        if (outboundSessions[session.targetPeerId] !== session) return
        session.iceState = newState
        when (newState) {
            PeerConnection.IceConnectionState.CONNECTED,
            PeerConnection.IceConnectionState.COMPLETED,
            -> {
                outboundRetries[session.targetPeerId] = 0
                session.disconnectCheckScheduled = false
            }

            PeerConnection.IceConnectionState.DISCONNECTED -> {
                if (!session.disconnectCheckScheduled) {
                    session.disconnectCheckScheduled = true
                    executor.schedule(
                        {
                            if (outboundSessions[session.targetPeerId] === session &&
                                session.iceState == PeerConnection.IceConnectionState.DISCONNECTED
                            ) {
                                dropOutboundSession(session)
                                scheduleOutboundRetry(session.streamPeerId, session.targetPeerId)
                            }
                        },
                        ICE_DISCONNECTED_GRACE_MS,
                        TimeUnit.MILLISECONDS,
                    )
                }
            }

            PeerConnection.IceConnectionState.FAILED -> {
                dropOutboundSession(session)
                scheduleOutboundRetry(session.streamPeerId, session.targetPeerId)
            }

            else -> Unit
        }
    }

    private fun dropOutboundSession(session: OutboundSession) {
        if (outboundSessions[session.targetPeerId] === session) {
            outboundSessions.remove(session.targetPeerId)
        }
        runCatching { session.peerConnection.dispose() }
    }

    private fun scheduleOutboundRetry(myPeerId: String, targetPeerId: String) {
        if (disposed || localVideoTrack == null || localPeerId != myPeerId) return
        val attempts = outboundRetries[targetPeerId] ?: 0
        if (attempts >= MAX_OUTBOUND_ICE_RETRIES) return
        outboundRetries[targetPeerId] = attempts + 1
        val ticket = ++retryTicketSeq
        outboundRetryTickets[targetPeerId] = ticket
        executor.schedule(
            {
                if (!disposed &&
                    localVideoTrack != null &&
                    localPeerId == myPeerId &&
                    outboundRetryTickets[targetPeerId] == ticket &&
                    !outboundSessions.containsKey(targetPeerId)
                ) {
                    createOutboundSession(myPeerId, targetPeerId)
                    reapplyOutboundEncodings()
                }
            },
            OUTBOUND_RETRY_DELAY_MS,
            TimeUnit.MILLISECONDS,
        )
    }

    private fun flushPendingCandidates(pc: PeerConnection, pending: MutableList<IceCandidate>) {
        pending.forEach { pc.addIceCandidate(it) }
        pending.clear()
    }

    private fun publishInboundState() {
        _remoteStreams.value = inboundSessions.mapValues { (streamId, s) ->
            RemoteStreamUi(
                streamPeerId = streamId,
                videoTrack = s.videoTrack,
                audioTrack = s.audioTrack,
                volume = s.volume,
                iceState = s.iceState,
            )
        }
    }

    companion object {
        private const val MAX_OUTBOUND_ICE_RETRIES = 3
        private const val OUTBOUND_RETRY_DELAY_MS = 1_500L
        private const val ICE_DISCONNECTED_GRACE_MS = 10_000L

        private val initLock = Any()

        @Volatile
        private var factoryInitialized = false

        private fun ensureFactoryInitialized(appContext: Context) {
            if (factoryInitialized) return
            synchronized(initLock) {
                if (factoryInitialized) return
                PeerConnectionFactory.initialize(
                    PeerConnectionFactory.InitializationOptions.builder(appContext)
                        .setEnableInternalTracer(false)
                        .createInitializationOptions(),
                )
                factoryInitialized = true
            }
        }
    }
}

private open class SimplePeerConnectionObserver : PeerConnection.Observer {
    override fun onSignalingChange(newState: PeerConnection.SignalingState) {}
    override fun onIceConnectionChange(newState: PeerConnection.IceConnectionState) {}
    override fun onIceConnectionReceivingChange(receiving: Boolean) {}
    override fun onIceGatheringChange(newState: PeerConnection.IceGatheringState) {}
    override fun onIceCandidate(candidate: IceCandidate) {}
    override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>) {}
    override fun onAddStream(stream: MediaStream) {}
    override fun onRemoveStream(stream: MediaStream) {}
    override fun onDataChannel(dataChannel: DataChannel) {}
    override fun onRenegotiationNeeded() {}
    override fun onAddTrack(receiver: RtpReceiver, mediaStreams: Array<out MediaStream>) {}
}

private class SimpleSdpObserver(
    private val onSuccess: () -> Unit = {},
    private val onCreateSuccess: (SessionDescription) -> Unit = {},
) : SdpObserver {
    override fun onCreateSuccess(sdp: SessionDescription) = onCreateSuccess.invoke(sdp)
    override fun onSetSuccess() = onSuccess()
    override fun onCreateFailure(error: String) {}
    override fun onSetFailure(error: String) {}
}

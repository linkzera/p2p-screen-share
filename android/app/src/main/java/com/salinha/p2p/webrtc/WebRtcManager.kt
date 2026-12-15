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
    private val executor = Executors.newSingleThreadExecutor()
    val eglBase: EglBase

    private val iceServers: List<PeerConnection.IceServer> =
        IceServersConfig.parse(BuildConfig.DEFAULT_ICE_SERVERS_JSON)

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
    )

    private val inboundSessions = mutableMapOf<String, InboundSession>()
    private val outboundSessions = mutableMapOf<String, OutboundSession>()

    private var localVideoCapturer: VideoCapturer? = null
    private var surfaceTextureHelper: SurfaceTextureHelper? = null
    private var localVideoSource: VideoSource? = null
    private var localVideoTrack: VideoTrack? = null
    private var localAudioSource: AudioSource? = null
    private var localAudioTrack: AudioTrack? = null
    private var localPeerId: String? = null
    private var currentQuality: MobileQualityPreset = MobileQualityPreset.P720_30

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
            inboundSessions.remove(streamPeerId)?.peerConnection?.dispose()

            val rtcConfig = PeerConnection.RTCConfiguration(iceServers).apply {
                sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
                continualGatheringPolicy = PeerConnection.ContinualGatheringPolicy.GATHER_CONTINUALLY
            }

            lateinit var session: InboundSession
            val pc = peerConnectionFactory.createPeerConnection(
                rtcConfig,
                object : SimplePeerConnectionObserver() {
                    override fun onIceCandidate(candidate: IceCandidate) {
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

                    override fun onIceConnectionChange(newState: PeerConnection.IceConnectionState) {
                        executor.execute {
                            session.iceState = newState
                            publishInboundState()
                        }
                    }

                    override fun onTrack(transceiver: RtpTransceiver) {
                        val track = transceiver.receiver.track() ?: return
                        executor.execute {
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
                                                    signalingBridge.sendAnswer(
                                                        targetPeerId = fromPeerId,
                                                        streamPeerId = streamPeerId,
                                                        sdp = SessionDescriptionPayload(
                                                            type = SdpType.ANSWER,
                                                            sdp = h264Answer.description,
                                                        ),
                                                    )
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
            inboundSessions.remove(streamPeerId)?.peerConnection?.dispose()
            publishInboundState()
        }
    }

    fun startScreenShare(
        localPeerId: String,
        mediaProjectionResultData: Intent,
        quality: MobileQualityPreset,
        includeMicrophone: Boolean,
        targetPeerIds: List<String>,
        onProjectionStopped: () -> Unit,
        onError: (Throwable) -> Unit = {},
    ) {
        startVideoShare(localPeerId, quality, includeMicrophone, targetPeerIds, onProjectionStopped, onError) { onStopped ->
            ScreenCapturerAndroid(mediaProjectionResultData, object : android.media.projection.MediaProjection.Callback() {
                override fun onStop() = onStopped()
            })
        }
    }

    fun startCameraShare(
        localPeerId: String,
        quality: MobileQualityPreset,
        targetPeerIds: List<String>,
        onError: (Throwable) -> Unit = {},
    ) {
        startVideoShare(localPeerId, quality, false, targetPeerIds, {}, onError) { _ ->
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
        targetPeerIds: List<String>,
        onCaptureStopped: () -> Unit,
        onError: (Throwable) -> Unit,
        createCapturer: (onStopped: () -> Unit) -> VideoCapturer,
    ) {
        executor.execute {
            try {
                stopScreenShareInternal()
                this.localPeerId = localPeerId
                this.currentQuality = quality

                val capturer = createCapturer(onCaptureStopped)
                val helper = SurfaceTextureHelper.create("SalinhaScreenCapture", eglBase.eglBaseContext)
                val videoSource = peerConnectionFactory.createVideoSource(true)
                localVideoCapturer = capturer
                surfaceTextureHelper = helper
                localVideoSource = videoSource

                capturer.initialize(helper, appContext, videoSource.capturerObserver)
                capturer.startCapture(quality.width, quality.height, quality.fps)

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
            outboundSessions.remove(targetPeerId)?.peerConnection?.dispose()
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

    fun closeAllSessions() {
        executor.execute {
            stopScreenShareInternal()
            inboundSessions.values.forEach { it.peerConnection.dispose() }
            inboundSessions.clear()
            publishInboundState()
        }
    }

    fun dispose() {
        executor.execute {
            stopScreenShareInternal()
            inboundSessions.values.forEach { it.peerConnection.dispose() }
            inboundSessions.clear()
            _remoteStreams.value = emptyMap()
            peerConnectionFactory.dispose()
            eglBase.release()
        }
        executor.shutdown()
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
                                signalingBridge.sendOffer(
                                    targetPeerId = targetPeerId,
                                    streamPeerId = myPeerId,
                                    sdp = SessionDescriptionPayload(
                                        type = SdpType.OFFER,
                                        sdp = h264Offer.description,
                                    ),
                                )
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
        outboundSessions.values.forEach { it.peerConnection.dispose() }
        outboundSessions.clear()
        runCatching { localVideoCapturer?.stopCapture() }
        localVideoCapturer?.dispose()
        localVideoCapturer = null
        surfaceTextureHelper?.dispose()
        surfaceTextureHelper = null
        localVideoTrack?.dispose()
        localVideoTrack = null
        localVideoSource?.dispose()
        localVideoSource = null
        localAudioTrack?.dispose()
        localAudioTrack = null
        localAudioSource?.dispose()
        localAudioSource = null
        localPeerId = null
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

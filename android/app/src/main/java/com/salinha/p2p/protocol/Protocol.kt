package com.salinha.p2p.protocol

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonClassDiscriminator

object ProtocolConstants {
    const val MAX_PARTICIPANTS = 7
    const val ROOM_CODE_LENGTH = 6
    const val MIN_ROOM_CODE_LENGTH = 3
    const val MAX_ROOM_CODE_LENGTH = 20
    const val MAX_DISPLAY_NAME_LENGTH = 32
    const val PROTOCOL_VERSION = 1
    const val MAX_SDP_LENGTH = 64_000
    const val MAX_ICE_CANDIDATE_LENGTH = 2_048
    const val MAX_PEER_ID_LENGTH = 128
    const val MIN_ROOM_PASSWORD_LENGTH = 4
    const val MAX_ROOM_PASSWORD_LENGTH = 64
}

@Serializable
data class PeerInfo(
    val peerId: String,
    val displayName: String,
    val isStreaming: Boolean,
)

@Serializable
enum class SdpType {
    @SerialName("offer")
    OFFER,

    @SerialName("answer")
    ANSWER,
}

@Serializable
data class SessionDescriptionPayload(
    val type: SdpType,
    val sdp: String,
)

@Serializable
data class IceCandidatePayload(
    val candidate: String,
    val sdpMid: String? = null,
    val sdpMLineIndex: Int? = null,
    val usernameFragment: String? = null,
)

@OptIn(ExperimentalSerializationApi::class)
@Serializable
@JsonClassDiscriminator("type")
sealed interface ClientMessage {
    @Serializable
    @SerialName("create-room")
    data class CreateRoom(
        val displayName: String? = null,
        val password: String? = null,
        val protocolVersion: Int = ProtocolConstants.PROTOCOL_VERSION,
    ) : ClientMessage

    @Serializable
    @SerialName("join-room")
    data class JoinRoom(
        val roomCode: String,
        val displayName: String? = null,
        val password: String? = null,
        val protocolVersion: Int = ProtocolConstants.PROTOCOL_VERSION,
    ) : ClientMessage

    @Serializable
    @SerialName("stream-state")
    data class StreamState(
        val isStreaming: Boolean,
    ) : ClientMessage

    @Serializable
    @SerialName("receiver-state")
    data class ReceiverState(
        val targetPeerId: String,
        val streamPeerId: String,
        val receiving: Boolean,
    ) : ClientMessage

    @Serializable
    @SerialName("offer")
    data class Offer(
        val targetPeerId: String,
        val streamPeerId: String,
        val sdp: SessionDescriptionPayload,
    ) : ClientMessage

    @Serializable
    @SerialName("answer")
    data class Answer(
        val targetPeerId: String,
        val streamPeerId: String,
        val sdp: SessionDescriptionPayload,
    ) : ClientMessage

    @Serializable
    @SerialName("ice-candidate")
    data class IceCandidate(
        val targetPeerId: String,
        val streamPeerId: String,
        val candidate: IceCandidatePayload,
    ) : ClientMessage

    @Serializable
    @SerialName("leave-room")
    data object LeaveRoom : ClientMessage
}

@OptIn(ExperimentalSerializationApi::class)
@Serializable
@JsonClassDiscriminator("type")
sealed interface ServerMessage {
    @Serializable
    @SerialName("room-created")
    data class RoomCreated(
        val roomCode: String,
        val peerId: String,
        val displayName: String,
        val protocolVersion: Int? = null,
    ) : ServerMessage

    @Serializable
    @SerialName("room-joined")
    data class RoomJoined(
        val roomCode: String,
        val peerId: String,
        val displayName: String,
        val peers: List<PeerInfo>,
        val protocolVersion: Int? = null,
    ) : ServerMessage

    @Serializable
    @SerialName("peer-joined")
    data class PeerJoined(
        val peer: PeerInfo,
    ) : ServerMessage

    @Serializable
    @SerialName("peer-left")
    data class PeerLeft(
        val peerId: String,
    ) : ServerMessage

    @Serializable
    @SerialName("peer-stream-state")
    data class PeerStreamState(
        val peerId: String,
        val isStreaming: Boolean,
    ) : ServerMessage

    @Serializable
    @SerialName("receiver-state")
    data class ReceiverState(
        val fromPeerId: String,
        val streamPeerId: String,
        val receiving: Boolean,
    ) : ServerMessage

    @Serializable
    @SerialName("offer")
    data class Offer(
        val fromPeerId: String,
        val streamPeerId: String,
        val sdp: SessionDescriptionPayload,
    ) : ServerMessage

    @Serializable
    @SerialName("answer")
    data class Answer(
        val fromPeerId: String,
        val streamPeerId: String,
        val sdp: SessionDescriptionPayload,
    ) : ServerMessage

    @Serializable
    @SerialName("ice-candidate")
    data class IceCandidate(
        val fromPeerId: String,
        val streamPeerId: String,
        val candidate: IceCandidatePayload,
    ) : ServerMessage

    @Serializable
    @SerialName("error")
    data class Error(
        val code: String,
        val message: String,
    ) : ServerMessage
}

object ProtocolCodec {
    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    private val ROOM_CODE_REGEX = Regex("^[A-Z0-9][A-Z0-9_-]{2,19}$")

    fun normalizeRoomCode(code: String): String = code.trim().uppercase()

    fun isValidRoomCode(code: String): Boolean = ROOM_CODE_REGEX.matches(code)

    /**
     * Removes control characters and Unicode bidi/format spoofing characters, then
     * truncates by Unicode code point (never splitting surrogate pairs).
     */
    fun sanitizeDisplayName(name: String?): String {
        if (name == null) return ""
        val filtered = buildString(name.length) {
            var i = 0
            while (i < name.length) {
                val cp = name.codePointAt(i)
                val charCount = Character.charCount(cp)
                val isBlocked =
                    cp < 0x20 ||
                        (cp in 0x7F..0x9F) ||
                        cp == 0x200E ||
                        cp == 0x200F ||
                        cp == 0xFEFF ||
                        (cp in 0x202A..0x202E) ||
                        (cp in 0x2066..0x2069)
                if (!isBlocked) {
                    appendCodePoint(cp)
                }
                i += charCount
            }
        }
        val trimmed = filtered.trim()
        val out = StringBuilder()
        var count = 0
        var i = 0
        while (i < trimmed.length && count < ProtocolConstants.MAX_DISPLAY_NAME_LENGTH) {
            val cp = trimmed.codePointAt(i)
            out.appendCodePoint(cp)
            i += Character.charCount(cp)
            count++
        }
        return out.toString()
    }

    fun isSupportedProtocolVersion(version: Int?): Boolean =
        version == null || version <= ProtocolConstants.PROTOCOL_VERSION

    fun serializeClientMessage(message: ClientMessage): String =
        json.encodeToString(ClientMessage.serializer(), message)

    fun parseServerMessage(raw: String): ServerMessage? {
        val parsed = runCatching { json.decodeFromString(ServerMessage.serializer(), raw) }.getOrNull()
            ?: return null
        return if (isValidServerMessage(parsed)) parsed else null
    }

    private fun isNonEmptyString(value: String): Boolean = value.trim().isNotEmpty()

    private fun isValidId(value: String): Boolean =
        isNonEmptyString(value) && value.length <= ProtocolConstants.MAX_PEER_ID_LENGTH

    private fun isValidPeerInfo(peer: PeerInfo): Boolean =
        isValidId(peer.peerId) &&
            isNonEmptyString(peer.displayName) &&
            peer.displayName.codePointCount(0, peer.displayName.length) <= ProtocolConstants.MAX_DISPLAY_NAME_LENGTH

    private fun isValidSdp(payload: SessionDescriptionPayload, expectedType: SdpType): Boolean =
        payload.type == expectedType &&
            payload.sdp.isNotEmpty() &&
            payload.sdp.length <= ProtocolConstants.MAX_SDP_LENGTH

    private fun isValidIceCandidate(payload: IceCandidatePayload): Boolean =
        payload.candidate.length <= ProtocolConstants.MAX_ICE_CANDIDATE_LENGTH

    private fun isValidProtocolVersion(version: Int?): Boolean =
        version == null || version in 1..9999

    private fun isValidServerMessage(msg: ServerMessage): Boolean = when (msg) {
        is ServerMessage.RoomCreated ->
            isNonEmptyString(msg.roomCode) &&
                isValidId(msg.peerId) &&
                isNonEmptyString(msg.displayName) &&
                isValidProtocolVersion(msg.protocolVersion)

        is ServerMessage.RoomJoined ->
            isNonEmptyString(msg.roomCode) &&
                isValidId(msg.peerId) &&
                isNonEmptyString(msg.displayName) &&
                msg.peers.size <= ProtocolConstants.MAX_PARTICIPANTS &&
                msg.peers.all(::isValidPeerInfo) &&
                isValidProtocolVersion(msg.protocolVersion)

        is ServerMessage.PeerJoined -> isValidPeerInfo(msg.peer)
        is ServerMessage.PeerLeft -> isValidId(msg.peerId)
        is ServerMessage.PeerStreamState -> isValidId(msg.peerId)
        is ServerMessage.ReceiverState ->
            isValidId(msg.fromPeerId) && isValidId(msg.streamPeerId)

        is ServerMessage.Offer ->
            isValidId(msg.fromPeerId) &&
                isValidId(msg.streamPeerId) &&
                isValidSdp(msg.sdp, SdpType.OFFER)

        is ServerMessage.Answer ->
            isValidId(msg.fromPeerId) &&
                isValidId(msg.streamPeerId) &&
                isValidSdp(msg.sdp, SdpType.ANSWER)

        is ServerMessage.IceCandidate ->
            isValidId(msg.fromPeerId) &&
                isValidId(msg.streamPeerId) &&
                isValidIceCandidate(msg.candidate)

        is ServerMessage.Error ->
            isNonEmptyString(msg.code) &&
                msg.code.length <= 64 &&
                isNonEmptyString(msg.message) &&
                msg.message.length <= 512
    }
}

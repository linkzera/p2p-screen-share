package com.salinha.p2p.webrtc

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.webrtc.PeerConnection

@Serializable
data class RawIceServerEntry(
    val urls: kotlinx.serialization.json.JsonElement,
    val username: String? = null,
    val credential: String? = null,
)

object IceServersConfig {
    private val json = Json { ignoreUnknownKeys = true }
    private val allowedPrefixes = listOf("stun:", "turn:", "turns:")

    val DEFAULT_STUN_SERVERS: List<PeerConnection.IceServer> = listOf(
        PeerConnection.IceServer.builder("stun:stun.l.google.com:19302").createIceServer(),
        PeerConnection.IceServer.builder("stun:stun1.l.google.com:19302").createIceServer(),
    )

    fun parse(rawJson: String?): List<PeerConnection.IceServer> {
        val entries = parseRawEntries(rawJson) ?: return DEFAULT_STUN_SERVERS
        return entries.map { entry ->
            val builder = PeerConnection.IceServer.builder(entry.urls)
            if (!entry.username.isNullOrEmpty()) {
                builder.setUsername(entry.username)
            }
            if (!entry.credential.isNullOrEmpty()) {
                builder.setPassword(entry.credential)
            }
            builder.createIceServer()
        }
    }

    data class ParsedEntry(
        val urls: List<String>,
        val username: String? = null,
        val credential: String? = null,
    )

    fun parseRawEntries(rawJson: String?): List<ParsedEntry>? {
        val trimmed = rawJson?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        val decoded = runCatching { json.decodeFromString<List<RawIceServerEntry>>(trimmed) }.getOrNull()
            ?: return null
        if (decoded.isEmpty() || decoded.size > 10) return null

        val result = mutableListOf<ParsedEntry>()
        for (item in decoded) {
            val urls = when (val el = item.urls) {
                is kotlinx.serialization.json.JsonPrimitive -> if (el.isString) listOf(el.content) else return null
                is kotlinx.serialization.json.JsonArray -> el.mapNotNull {
                    (it as? kotlinx.serialization.json.JsonPrimitive)?.takeIf { p -> p.isString }?.content
                }.takeIf { it.size == el.size } ?: return null
                else -> return null
            }
            if (urls.isEmpty()) return null
            if (urls.any { u -> allowedPrefixes.none { prefix -> u.lowercase().startsWith(prefix) } }) {
                return null
            }
            result += ParsedEntry(
                urls = urls,
                username = item.username,
                credential = item.credential,
            )
        }
        return result.ifEmpty { null }
    }
}

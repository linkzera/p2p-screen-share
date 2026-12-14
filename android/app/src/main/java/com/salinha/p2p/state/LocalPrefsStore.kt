package com.salinha.p2p.state

import android.content.Context
import com.salinha.p2p.BuildConfig
import com.salinha.p2p.protocol.ProtocolCodec

class LocalPrefsStore(context: Context) {
    private val prefs = context.getSharedPreferences("salinha_prefs", Context.MODE_PRIVATE)

    fun getDisplayName(): String =
        prefs.getString(KEY_DISPLAY_NAME, "").orEmpty()

    fun saveDisplayName(name: String) {
        val sanitized = ProtocolCodec.sanitizeDisplayName(name)
        prefs.edit().putString(KEY_DISPLAY_NAME, sanitized).apply()
    }

    fun getRecentRooms(): List<String> {
        val raw = prefs.getString(KEY_RECENT_ROOMS, "").orEmpty()
        if (raw.isBlank()) return emptyList()
        return raw.split(",").map { it.trim() }.filter { ProtocolCodec.isValidRoomCode(it) }.take(5)
    }

    fun addRecentRoom(roomCode: String) {
        val normalized = ProtocolCodec.normalizeRoomCode(roomCode)
        if (!ProtocolCodec.isValidRoomCode(normalized)) return
        val updated = (listOf(normalized) + getRecentRooms().filterNot { it == normalized }).take(5)
        prefs.edit().putString(KEY_RECENT_ROOMS, updated.joinToString(",")).apply()
    }

    fun getSignalingUrl(): String {
        val saved = prefs.getString(KEY_SIGNALING_URL, null)?.trim()
        return if (!saved.isNullOrEmpty()) saved else BuildConfig.DEFAULT_SIGNALING_URL
    }

    fun saveSignalingUrl(url: String) {
        val trimmed = url.trim()
        if (trimmed.isEmpty()) {
            prefs.edit().remove(KEY_SIGNALING_URL).apply()
        } else {
            prefs.edit().putString(KEY_SIGNALING_URL, trimmed).apply()
        }
    }

    companion object {
        private const val KEY_DISPLAY_NAME = "display_name"
        private const val KEY_RECENT_ROOMS = "recent_rooms"
        private const val KEY_SIGNALING_URL = "signaling_url"
    }
}

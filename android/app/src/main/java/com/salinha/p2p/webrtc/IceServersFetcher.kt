package com.salinha.p2p.webrtc

import com.salinha.p2p.signaling.SignalingUrlValidator
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import java.util.concurrent.TimeUnit

object IceServersFetcher {
    private val http = OkHttpClient.Builder()
        .connectTimeout(12, TimeUnit.SECONDS)
        .readTimeout(12, TimeUnit.SECONDS)
        .build()

    suspend fun fetchIceServersJson(signalingWsUrl: String): String? = withContext(Dispatchers.IO) {
        val parsed = SignalingUrlValidator.parse(signalingWsUrl) ?: return@withContext null
        val scheme = if (parsed.url.startsWith("wss://", ignoreCase = true)) "https" else "http"
        val base = parsed.url.substringAfter("://").substringBefore("?")
        val url = "$scheme://$base/api/ice-servers"
        val request = Request.Builder().url(url).get().build()
        val response = runCatching { http.newCall(request).execute() }.getOrNull() ?: return@withContext null
        response.use { res ->
            if (!res.isSuccessful) return@withContext null
            val body = res.body?.string()?.trim().orEmpty()
            if (body.isEmpty()) return@withContext null
            val entries = IceServersConfig.parseRawEntries(body) ?: return@withContext null
            if (entries.isEmpty()) return@withContext null
            body
        }
    }
}
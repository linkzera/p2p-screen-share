package com.salinha.p2p.webrtc

object SdpH264Helper {
    private val RTPMAP_H264_REGEX = Regex("^a=rtpmap:(\\d+)\\s+H264/\\d+", RegexOption.IGNORE_CASE)
    private val FMTP_REGEX = Regex("^a=fmtp:(\\d+)\\s+(.+)$", RegexOption.IGNORE_CASE)
    private val PREFERRED_PROFILE_REGEX = Regex("profile-level-id=(?:42e0|4200|4d00)", RegexOption.IGNORE_CASE)

    /**
     * Reorders payload types on `m=video` lines to prioritize H.264
     * (Constrained/Baseline/Main profiles first) so `str0m` and Electron
     * consistently negotiate H.264.
     */
    fun preferH264(sdp: String): String {
        val lineSeparator = if (sdp.contains("\r\n")) "\r\n" else "\n"
        val lines = sdp.split(Regex("\r?\n")).toMutableList()

        val h264Pts = mutableSetOf<String>()
        val fmtpByPt = mutableMapOf<String, String>()

        for (line in lines) {
            RTPMAP_H264_REGEX.find(line)?.let { match ->
                h264Pts += match.groupValues[1]
            }
            FMTP_REGEX.find(line)?.let { match ->
                fmtpByPt[match.groupValues[1]] = match.groupValues[2]
            }
        }
        if (h264Pts.isEmpty()) return sdp

        val preferredH264 = h264Pts.filter { pt ->
            val fmtp = fmtpByPt[pt].orEmpty()
            PREFERRED_PROFILE_REGEX.containsMatchIn(fmtp)
        }
        val otherH264 = h264Pts.filterNot { it in preferredH264 }
        val orderedH264 = preferredH264 + otherH264

        for (i in lines.indices) {
            val line = lines[i]
            if (!line.startsWith("m=video ")) continue
            val parts = line.split(" ").filter { it.isNotEmpty() }
            if (parts.size <= 3) continue
            val header = parts.take(3)
            val payloads = parts.drop(3)
            val reordered = orderedH264.filter { it in payloads } + payloads.filterNot { it in h264Pts }
            lines[i] = (header + reordered).joinToString(" ")
        }
        return lines.joinToString(lineSeparator)
    }
}

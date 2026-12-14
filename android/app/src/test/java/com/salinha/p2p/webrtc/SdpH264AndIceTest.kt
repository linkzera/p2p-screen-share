package com.salinha.p2p.webrtc

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SdpH264AndIceTest {
    @Test
    fun `preferH264 moves constrained baseline H264 payload type first`() {
        val sdp = listOf(
            "v=0",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 98 102",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "a=fmtp:98 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f",
            "a=rtpmap:102 H264/90000",
            "a=fmtp:102 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
        ).joinToString("\r\n")

        val updated = SdpH264Helper.preferH264(sdp)
        val mLine = updated.split("\r\n").first { it.startsWith("m=video ") }
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 102 98 96", mLine)
    }

    @Test
    fun `IceServersConfig parses valid TURN json and rejects invalid schemes`() {
        val valid = """[{"urls":["turn:turn.example.com:3478?transport=udp","turns:turn.example.com:5349"],"username":"u","credential":"p"}]"""
        val parsed = IceServersConfig.parseRawEntries(valid)
        assertEquals(1, parsed?.size)
        assertTrue(parsed?.first()?.urls?.contains("turns:turn.example.com:5349") == true)

        assertNull(IceServersConfig.parseRawEntries("""[{"urls":"http://invalid"}]"""))
        assertNull(IceServersConfig.parseRawEntries("not-json"))
    }
}

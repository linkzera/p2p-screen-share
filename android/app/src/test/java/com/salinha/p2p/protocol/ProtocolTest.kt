package com.salinha.p2p.protocol

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ProtocolTest {
    @Test
    fun `normalizeRoomCode trims and uppercases`() {
        assertEquals("ABC-123", ProtocolCodec.normalizeRoomCode("  abc-123 "))
        assertTrue(ProtocolCodec.isValidRoomCode("ABC-123"))
        assertFalse(ProtocolCodec.isValidRoomCode("AB"))
        assertFalse(ProtocolCodec.isValidRoomCode("-INVALID"))
    }

    @Test
    fun `sanitizeDisplayName strips bidi spoofing and control chars`() {
        val dirty = "\u0007\u202EAdmin\u200F  "
        assertEquals("Admin", ProtocolCodec.sanitizeDisplayName(dirty))
    }

    @Test
    fun `sanitizeDisplayName truncates by codepoint`() {
        val longName = "A".repeat(40)
        assertEquals(32, ProtocolCodec.sanitizeDisplayName(longName).length)
    }

    @Test
    fun `serializeClientMessage includes type discriminator and protocolVersion`() {
        val json = ProtocolCodec.serializeClientMessage(
            ClientMessage.JoinRoom(roomCode = "SALINHA", displayName = "Amigo"),
        )
        assertTrue(json.contains("\"type\":\"join-room\""))
        assertTrue(json.contains("\"roomCode\":\"SALINHA\""))
        assertTrue(json.contains("\"protocolVersion\":1"))
    }

    @Test
    fun `parseServerMessage parses valid room-joined and rejects oversized SDP`() {
        val valid = """
            {
              "type":"room-joined",
              "roomCode":"ABC123",
              "peerId":"p1",
              "displayName":"Amigo",
              "peers":[{"peerId":"p2","displayName":"Host","isStreaming":true}],
              "protocolVersion":1
            }
        """.trimIndent()
        val parsed = ProtocolCodec.parseServerMessage(valid)
        assertNotNull(parsed)
        assertTrue(parsed is ServerMessage.RoomJoined)

        val hugeSdp = "v=0\r\n" + "a".repeat(ProtocolConstants.MAX_SDP_LENGTH + 1)
        val invalidOffer = """
            {
              "type":"offer",
              "fromPeerId":"p2",
              "streamPeerId":"p2",
              "sdp":{"type":"offer","sdp":"$hugeSdp"}
            }
        """.trimIndent()
        assertNull(ProtocolCodec.parseServerMessage(invalidOffer))
    }
}

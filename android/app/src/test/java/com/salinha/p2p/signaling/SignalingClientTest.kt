package com.salinha.p2p.signaling

import com.salinha.p2p.protocol.ClientMessage
import com.salinha.p2p.protocol.ServerMessage
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CopyOnWriteArrayList

class SignalingClientTest {
    @Test
    fun `SignalingUrlValidator accepts wss and localhost ws and rejects credentials`() {
        assertNotNull(SignalingUrlValidator.parse("wss://signal.salinha.app"))
        assertNotNull(SignalingUrlValidator.parse("ws://10.0.2.2:8787"))
        assertNull(SignalingUrlValidator.parse("https://signal.salinha.app"))
        assertNull(SignalingUrlValidator.parse("wss://user:pass@signal.salinha.app"))
    }

    @Test
    fun `computeReconnectDelayMs stays bounded`() {
        val d0 = computeReconnectDelayMs(attempt = 0, randomValue = 0.5)
        val d5 = computeReconnectDelayMs(attempt = 5, randomValue = 0.5)
        assertEquals(1_000L, d0)
        assertEquals(30_000L, d5)
    }

    @Test
    fun `SignalingClient connects and exchanges room messages`() = runBlocking {
        val server = MockWebServer()
        server.enqueue(
            MockResponse().withWebSocketUpgrade(
                object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        if (text.contains("\"create-room\"")) {
                            webSocket.send(
                                """{"type":"room-created","roomCode":"XYZ999","peerId":"p1","displayName":"Amigo","protocolVersion":1}""",
                            )
                        }
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        webSocket.close(code, reason)
                    }
                },
            ),
        )
        server.start()
        try {
            val client = SignalingClient()
            val wsUrl = server.url("/").toString().replaceFirst("http://", "ws://")
            val roomCreated = async(start = CoroutineStart.UNDISPATCHED) {
                withTimeout(5_000) {
                    client.events.filterIsInstance<SignalingEvent.MessageReceived>().first()
                }
            }
            client.connect(wsUrl)

            withTimeout(5_000) {
                client.connectionState.first { it == ConnectionState.CONNECTED }
            }
            assertTrue(client.send(ClientMessage.CreateRoom(displayName = "Amigo")))

            val msgEvent = roomCreated.await() as SignalingEvent.MessageReceived
            val created = msgEvent.message as ServerMessage.RoomCreated
            assertEquals("XYZ999", created.roomCode)
            client.disconnect()
        } finally {
            server.shutdown()
        }
    }

    @Test
    fun `SignalingClient does not auto-send join-room on initial connect`() = runBlocking {
        val received = CopyOnWriteArrayList<String>()
        val server = MockWebServer()
        server.enqueue(
            MockResponse().withWebSocketUpgrade(
                object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        received += text
                        if (text.contains("\"join-room\"")) {
                            webSocket.send(
                                """{"type":"room-joined","roomCode":"ABC123","peerId":"p1","displayName":"Amigo","peers":[],"protocolVersion":1}""",
                            )
                        }
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        webSocket.close(code, reason)
                    }
                },
            ),
        )
        server.start()
        try {
            val client = SignalingClient()
            client.setActiveRoom(ActiveRoomSession("ABC123", "Amigo", null))
            val wsUrl = server.url("/").toString().replaceFirst("http://", "ws://")
            val roomJoined = async(start = CoroutineStart.UNDISPATCHED) {
                withTimeout(5_000) {
                    client.events.filterIsInstance<SignalingEvent.MessageReceived>().first()
                }
            }
            client.connect(wsUrl)

            withTimeout(5_000) {
                client.connectionState.first { it == ConnectionState.CONNECTED }
            }
            assertEquals(
                "join-room não deve ser enviado automaticamente na conexão inicial",
                0,
                received.count { it.contains("\"join-room\"") },
            )
            assertTrue(client.send(ClientMessage.JoinRoom(roomCode = "ABC123", displayName = "Amigo")))

            roomJoined.await()
            assertEquals(1, received.count { it.contains("\"join-room\"") })
            client.disconnect()
        } finally {
            server.shutdown()
        }
    }
}

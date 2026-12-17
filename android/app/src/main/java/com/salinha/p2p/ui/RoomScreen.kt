package com.salinha.p2p.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ExitToApp
import androidx.compose.material.icons.automirrored.filled.StopScreenShare
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Cast
import androidx.compose.material.icons.filled.CameraAlt
import androidx.compose.material.icons.filled.Cameraswitch
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.FullscreenExit
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MicOff
import androidx.compose.material.icons.filled.VisibilityOff
import androidx.compose.material3.Badge
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.salinha.p2p.signaling.ConnectionState
import com.salinha.p2p.state.RoomUiState
import com.salinha.p2p.webrtc.MobileQualityPreset
import org.webrtc.EglBase

@Composable
fun RoomScreen(
    uiState: RoomUiState,
    eglBase: EglBase?,
    isFullscreen: Boolean,
    isInPipMode: Boolean,
    isStartingScreenShare: Boolean = false,
    onToggleFullscreen: () -> Unit,
    onFocusStream: (String) -> Unit,
    onToggleHideStream: (String) -> Unit,
    onVolumeChange: (String, Float) -> Unit,
    onStartScreenShare: (Boolean) -> Unit,
    onStartCameraShare: () -> Unit,
    onSwitchCamera: () -> Unit,
    onStopScreenShare: () -> Unit,
    onSelectQuality: (MobileQualityPreset) -> Unit,
    onDismissError: () -> Unit = {},
    onLeaveRoom: () -> Unit,
) {
    val clipboard = LocalClipboardManager.current
    var includeMicrophone by remember { mutableStateOf(false) }
    val streamingPeers = uiState.peers.filter { it.isStreaming }
    val visibleStreamingPeers =
        streamingPeers.filter { it.peerId !in uiState.hiddenStreamIds }
    val hiddenStreamingPeers =
        streamingPeers.filter { it.peerId in uiState.hiddenStreamIds }
    val focusedPeerId = uiState.focusedStreamPeerId
        ?.takeIf { id -> visibleStreamingPeers.any { it.peerId == id } }
        ?: visibleStreamingPeers.firstOrNull()?.peerId
    val focusedStream = focusedPeerId?.let { uiState.remoteStreams[it] }
    val focusedPeer = focusedPeerId?.let { id -> uiState.peers.find { it.peerId == id } }

    if (isInPipMode) {
        Box(modifier = Modifier.fillMaxSize().background(Color.Black)) {
            if (focusedStream != null && eglBase != null) {
                VideoSurfaceView(
                    videoTrack = focusedStream.videoTrack,
                    eglBase = eglBase,
                    modifier = Modifier.fillMaxSize(),
                    enableGestures = false,
                )
            }
        }
        return
    }

    if (isFullscreen && focusedStream != null && eglBase != null) {
        Box(modifier = Modifier.fillMaxSize().background(Color.Black)) {
            VideoSurfaceView(
                videoTrack = focusedStream.videoTrack,
                eglBase = eglBase,
                modifier = Modifier.fillMaxSize(),
            )
            IconButton(
                onClick = onToggleFullscreen,
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(16.dp),
            ) {
                Icon(
                    Icons.Default.FullscreenExit,
                    contentDescription = "Sair da tela cheia",
                    tint = Color.White,
                )
            }
        }
        return
    }

    Scaffold { innerPadding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            // Header
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column {
                        Text(
                            text = "Sala ${uiState.roomCode.orEmpty()}",
                            style = MaterialTheme.typography.titleLarge,
                            fontWeight = FontWeight.Bold,
                        )
                        val connLabel = when (uiState.connectionState) {
                            ConnectionState.CONNECTED -> "Conectado"
                            ConnectionState.RECONNECTING -> "Reconectando..."
                            ConnectionState.CONNECTING -> "Conectando..."
                            ConnectionState.DISCONNECTED -> "Desconectado"
                        }
                        Text(
                            text = "$connLabel • ${uiState.peers.size + 1} na sala",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(onClick = {
                        uiState.roomCode?.let { clipboard.setText(AnnotatedString(it)) }
                    }) {
                        Icon(Icons.Default.ContentCopy, contentDescription = "Copiar código")
                    }
                }

                Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (uiState.isLocalStreaming) {
                        if (uiState.isLocalCameraStreaming) {
                            IconButton(onClick = onSwitchCamera) {
                                Icon(Icons.Default.Cameraswitch, contentDescription = "Alternar câmera frontal ou traseira")
                            }
                        }
                        Button(
                            onClick = onStopScreenShare,
                            colors = ButtonDefaults.buttonColors(
                                containerColor = MaterialTheme.colorScheme.error,
                            ),
                        ) {
                            Icon(Icons.AutoMirrored.Filled.StopScreenShare, contentDescription = null)
                            Text(" Parar")
                        }
                    } else {
                        IconButton(
                            onClick = { includeMicrophone = !includeMicrophone },
                            enabled = !isStartingScreenShare,
                        ) {
                            Icon(
                                if (includeMicrophone) Icons.Default.Mic else Icons.Default.MicOff,
                                contentDescription = if (includeMicrophone) {
                                    "Desligar microfone na transmissão"
                                } else {
                                    "Ligar microfone na transmissão"
                                },
                                tint = if (includeMicrophone) {
                                    MaterialTheme.colorScheme.primary
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                },
                            )
                        }
                        OutlinedButton(
                            onClick = { onStartScreenShare(includeMicrophone) },
                            enabled = !isStartingScreenShare,
                        ) {
                            Icon(Icons.Default.Cast, contentDescription = null)
                            Text(if (isStartingScreenShare) " Iniciando..." else " Transmitir")
                        }
                        IconButton(onClick = onStartCameraShare) {
                            Icon(Icons.Default.CameraAlt, contentDescription = "Transmitir câmera")
                        }
                    }
                    IconButton(onClick = onLeaveRoom) {
                        Icon(Icons.AutoMirrored.Filled.ExitToApp, contentDescription = "Sair da sala")
                    }
                }
            }

            uiState.errorMessage?.let { error ->
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.error.copy(alpha = 0.15f),
                    ),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = error,
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodyMedium,
                            modifier = Modifier.weight(1f),
                        )
                        TextButton(onClick = onDismissError) {
                            Text("OK")
                        }
                    }
                }
            }

            if (hiddenStreamingPeers.isNotEmpty()) {
                Card(
                    colors = CardDefaults.cardColors(
                        containerColor = MaterialTheme.colorScheme.surfaceVariant,
                    ),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(modifier = Modifier.padding(10.dp)) {
                        Text(
                            text = "Ocultas (${hiddenStreamingPeers.size}) — toque para mostrar",
                            style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Spacer(Modifier.height(6.dp))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            hiddenStreamingPeers.forEach { peer ->
                                OutlinedButton(onClick = { onToggleHideStream(peer.peerId) }) {
                                    Text(peer.displayName)
                                }
                            }
                        }
                    }
                }
            }

            // Player principal (só transmissões visíveis)
            if (focusedPeer != null && focusedPeer.isStreaming) {
                Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                ) {
                    Column {
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .aspectRatio(16f / 9f)
                                .background(Color.Black),
                        ) {
                            if (eglBase != null) {
                                VideoSurfaceView(
                                    videoTrack = focusedStream?.videoTrack,
                                    eglBase = eglBase,
                                    modifier = Modifier.fillMaxSize(),
                                )
                            } else {
                                Text(
                                    text = "Inicializando vídeo...",
                                    color = Color.White,
                                    modifier = Modifier.align(Alignment.Center),
                                )
                            }

                            IconButton(
                                onClick = onToggleFullscreen,
                                modifier = Modifier.align(Alignment.BottomEnd),
                            ) {
                                Icon(
                                    Icons.Default.Fullscreen,
                                    contentDescription = "Tela cheia",
                                    tint = Color.White,
                                )
                            }
                        }

                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "${focusedPeer.displayName} (ao vivo)",
                                    style = MaterialTheme.typography.titleSmall,
                                    fontWeight = FontWeight.SemiBold,
                                )
                                Text(
                                    text = "ICE: ${focusedStream?.iceState?.name ?: "CONNECTING"} • Pinça para zoom",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                            IconButton(onClick = { onToggleHideStream(focusedPeer.peerId) }) {
                                Icon(
                                    Icons.Default.VisibilityOff,
                                    contentDescription = "Ocultar live",
                                )
                            }
                        }
                    }
                }
            } else {
                Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(20.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Text(
                            text = "Nenhuma transmissão ativa no momento",
                            style = MaterialTheme.typography.titleSmall,
                        )
                        Spacer(Modifier.height(4.dp))
                        Text(
                            text = "Quando alguém iniciar uma live no PC ou celular, ela aparecerá aqui.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }

            // Seletor de qualidade de transmissão mobile
            var qualityExpanded by remember { mutableStateOf(false) }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "Participantes (${uiState.peers.size})",
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Box {
                    OutlinedButton(onClick = { qualityExpanded = true }) {
                        Text("Tx: ${uiState.qualityPreset.label}")
                    }
                    DropdownMenu(
                        expanded = qualityExpanded,
                        onDismissRequest = { qualityExpanded = false },
                    ) {
                        MobileQualityPreset.entries.forEach { preset ->
                            DropdownMenuItem(
                                text = { Text(preset.label) },
                                onClick = {
                                    onSelectQuality(preset)
                                    qualityExpanded = false
                                },
                            )
                        }
                    }
                }
            }

            // Lista de participantes e controle de volume
            LazyColumn(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(uiState.peers, key = { it.peerId }) { peer ->
                    val stream = uiState.remoteStreams[peer.peerId]
                    val isSelected = peer.peerId == focusedPeerId
                    Card(
                        colors = CardDefaults.cardColors(
                            containerColor = if (isSelected) {
                                MaterialTheme.colorScheme.surfaceVariant
                            } else {
                                MaterialTheme.colorScheme.surface
                            },
                        ),
                        modifier = Modifier
                            .fillMaxWidth()
                            .clickable(enabled = peer.isStreaming) {
                                onFocusStream(peer.peerId)
                            },
                    ) {
                        Column(modifier = Modifier.padding(12.dp)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(
                                    text = peer.displayName,
                                    style = MaterialTheme.typography.bodyLarge,
                                    fontWeight = FontWeight.Medium,
                                )
                                if (peer.isStreaming) {
                                    Badge(containerColor = MaterialTheme.colorScheme.primary) {
                                        Text("LIVE", color = MaterialTheme.colorScheme.onPrimary)
                                    }
                                }
                            }
                            if (stream != null && peer.isStreaming) {
                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Icon(
                                        Icons.AutoMirrored.Filled.VolumeUp,
                                        contentDescription = "Volume",
                                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                    Slider(
                                        value = stream.volume,
                                        onValueChange = { onVolumeChange(peer.peerId, it) },
                                        valueRange = 0f..1f,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

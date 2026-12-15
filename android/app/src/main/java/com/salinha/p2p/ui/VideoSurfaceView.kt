package com.salinha.p2p.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.viewinterop.AndroidView
import org.webrtc.EglBase
import org.webrtc.RendererCommon
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoTrack

@Composable
fun VideoSurfaceView(
    videoTrack: VideoTrack?,
    eglBase: EglBase,
    modifier: Modifier = Modifier,
    enableGestures: Boolean = true,
) {
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var attachedTrack by remember { mutableStateOf<VideoTrack?>(null) }

    val gestureModifier = if (enableGestures) {
        Modifier
            .pointerInput(Unit) {
                detectTapGestures(
                    onDoubleTap = {
                        scale = 1f
                        offset = Offset.Zero
                    },
                )
            }
            .pointerInput(Unit) {
                detectTransformGestures { _, pan, zoom, _ ->
                    val newScale = (scale * zoom).coerceIn(1f, 4f)
                    scale = newScale
                    offset = if (newScale > 1f) {
                        offset + pan
                    } else {
                        Offset.Zero
                    }
                }
            }
    } else {
        Modifier
    }

    Box(
        modifier = modifier
            .background(Color.Black)
            .clipToBounds()
            .then(gestureModifier),
    ) {
        AndroidView(
            modifier = Modifier
                .fillMaxSize()
                .graphicsLayer(
                    scaleX = scale,
                    scaleY = scale,
                    translationX = offset.x,
                    translationY = offset.y,
                ),
            factory = { context ->
                SurfaceViewRenderer(context).apply {
                    init(eglBase.eglBaseContext, null)
                    setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FIT)
                    setEnableHardwareScaler(true)
                }
            },
            update = { view ->
                view.keepScreenOn = videoTrack != null
                if (attachedTrack !== videoTrack) {
                    // A track remota pode ter sido descartada junto com o
                    // PeerConnection; remover o sink de uma track morta não pode
                    // derrubar a UI.
                    attachedTrack?.let { old -> runCatching { old.removeSink(view) } }
                    videoTrack?.let { track -> runCatching { track.addSink(view) } }
                    attachedTrack = videoTrack
                }
            },
            onRelease = { view ->
                attachedTrack?.let { old -> runCatching { old.removeSink(view) } }
                attachedTrack = null
                runCatching { view.release() }
            },
        )
    }
}

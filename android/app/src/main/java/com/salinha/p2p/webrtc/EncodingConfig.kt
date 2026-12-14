package com.salinha.p2p.webrtc

import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.sqrt

enum class MobileQualityPreset(
    val label: String,
    val width: Int,
    val height: Int,
    val fps: Int,
    val maxBitrateBps: Int,
) {
    P480_30("480p 30fps (Economia)", 854, 480, 30, 700_000),
    P720_30("720p 30fps (Padrão)", 1280, 720, 30, 1_500_000),
    P1080_30("1080p 30fps (Alta)", 1920, 1080, 30, 2_500_000),
}

data class OutboundVideoEncoding(
    val maxBitrateBps: Int,
    val maxFramerate: Int,
    val scaleResolutionDownBy: Double,
)

fun computeOutboundVideoEncoding(
    quality: MobileQualityPreset,
    peerCount: Int,
): OutboundVideoEncoding {
    val effectivePeers = max(1, peerCount)
    return when (effectivePeers) {
        1 -> OutboundVideoEncoding(quality.maxBitrateBps, quality.fps, 1.0)
        2 -> OutboundVideoEncoding((quality.maxBitrateBps * 0.8).roundToInt(), quality.fps, 1.0)
        3 -> OutboundVideoEncoding((quality.maxBitrateBps * 0.65).roundToInt(), quality.fps, 1.0)
        else -> OutboundVideoEncoding(
            maxBitrateBps = max(450_000, (quality.maxBitrateBps / sqrt(effectivePeers.toDouble())).roundToInt()),
            maxFramerate = quality.fps,
            scaleResolutionDownBy = if (quality == MobileQualityPreset.P1080_30) 1.5 else 1.0,
        )
    }
}

package com.salinha.p2p.webrtc

/**
 * Dimensões de captura para a rotação atual da tela. O MediaProjection captura
 * a tela como ela está: iniciar sempre em paisagem esticava/distorcia o vídeo
 * quando o celular estava em retrato.
 */
fun captureDimensions(
    preset: MobileQualityPreset,
    isLandscape: Boolean,
): Pair<Int, Int> =
    if (isLandscape) preset.width to preset.height else preset.height to preset.width

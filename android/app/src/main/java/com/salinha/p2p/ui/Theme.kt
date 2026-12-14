package com.salinha.p2p.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

private val SalinhaDarkColors = darkColorScheme(
    primary = Color(0xFF38BDF8),
    onPrimary = Color(0xFF06131F),
    secondary = Color(0xFF818CF8),
    background = Color(0xFF0B0E14),
    surface = Color(0xFF121826),
    surfaceVariant = Color(0xFF1E293B),
    onBackground = Color(0xFFF1F5F9),
    onSurface = Color(0xFFF1F5F9),
    onSurfaceVariant = Color(0xFF94A3B8),
    error = Color(0xFFF87171),
)

@Composable
fun SalinhaTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = SalinhaDarkColors,
        content = content,
    )
}

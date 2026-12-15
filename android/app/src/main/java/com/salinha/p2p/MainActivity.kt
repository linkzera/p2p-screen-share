package com.salinha.p2p

import android.Manifest
import android.app.Activity
import android.app.PictureInPictureParams
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.media.AudioManager
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.util.Rational
import android.view.Surface
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.salinha.p2p.state.RoomViewModel
import com.salinha.p2p.ui.HomeScreen
import com.salinha.p2p.ui.RoomScreen
import com.salinha.p2p.ui.SalinhaTheme
import com.salinha.p2p.webrtc.captureDimensions

class MainActivity : ComponentActivity() {
    private val viewModel: RoomViewModel by viewModels()

    private var isFullscreen by mutableStateOf(false)
    private var isInPip by mutableStateOf(false)
    private var isRequestingCapture by mutableStateOf(false)
    private var includeMicrophone by mutableStateOf(false)

    private val screenCaptureLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        isRequestingCapture = false
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            val preset = viewModel.uiState.value.qualityPreset
            val (width, height) = captureDimensions(preset, isLandscapeScreen())
            viewModel.startScreenShare(data, width, height, includeMicrophone)
        }
    }

    private val microphonePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (!granted) includeMicrophone = false
        requestNotificationThenConsent()
    }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) {
        launchScreenCaptureConsent()
    }

    private val cameraPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) viewModel.startCameraShare()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        // Keep Bluetooth headphones in high-quality A2DP media mode when watching streams.
        runCatching {
            val audioManager = getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            audioManager?.mode = AudioManager.MODE_NORMAL
        }

        setContent {
            SalinhaTheme {
                val uiState by viewModel.uiState.collectAsState()
                // Android 12+: permite o sistema entrar em PiP sozinho ao sair do
                // app com live ativa (transição suave, sem depender do
                // onUserLeaveHint, que fica para versões anteriores).
                val hasActiveLive =
                    uiState.roomCode != null && uiState.peers.any { it.isStreaming }
                LaunchedEffect(hasActiveLive) {
                    setPictureInPictureAutoEnter(hasActiveLive)
                }
                if (uiState.roomCode == null) {
                    HomeScreen(
                        uiState = uiState,
                        onJoinRoom = viewModel::joinRoom,
                        onCreateRoom = viewModel::createRoom,
                        onUpdateSignalingUrl = viewModel::updateSignalingUrl,
                        onDismissError = viewModel::clearError,
                    )
                } else {
                    RoomScreen(
                        uiState = uiState,
                        eglBase = viewModel.eglBase,
                        isFullscreen = isFullscreen,
                        isInPipMode = isInPip,
                        isStartingScreenShare = isRequestingCapture || uiState.isStartingStream,
                        onToggleFullscreen = ::toggleFullscreen,
                        onFocusStream = viewModel::focusStream,
                        onToggleHideStream = viewModel::toggleHideStream,
                        onVolumeChange = viewModel::setStreamVolume,
                        onStartScreenShare = ::requestScreenShare,
                        onStartCameraShare = ::requestCameraShare,
                        onSwitchCamera = viewModel::switchCamera,
                        onStopScreenShare = viewModel::stopScreenShare,
                        onSelectQuality = viewModel::setQualityPreset,
                        onDismissError = viewModel::clearError,
                        onLeaveRoom = {
                            if (isFullscreen) toggleFullscreen()
                            viewModel.leaveRoom()
                        },
                    )
                }
            }
        }
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        val state = viewModel.uiState.value
        val hasActiveLive = state.roomCode != null && state.peers.any { it.isStreaming }
        // Android 12+ entra via setAutoEnterEnabled; aqui cobrimos 8–11.
        if (hasActiveLive &&
            !isFinishing &&
            !isInPictureInPictureMode &&
            Build.VERSION.SDK_INT < Build.VERSION_CODES.S
        ) {
            val params = PictureInPictureParams.Builder()
                .setAspectRatio(Rational(16, 9))
                .build()
            // Alguns launchers/multi-window rejeitam a entrada em PiP.
            runCatching { enterPictureInPictureMode(params) }
        }
    }

    private fun setPictureInPictureAutoEnter(enabled: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        val params = PictureInPictureParams.Builder()
            .setAspectRatio(Rational(16, 9))
            .setAutoEnterEnabled(enabled)
            .build()
        runCatching { setPictureInPictureParams(params) }
    }

    override fun onPictureInPictureModeChanged(
        isInPictureInPictureMode: Boolean,
        newConfig: Configuration,
    ) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig)
        isInPip = isInPictureInPictureMode
    }

    override fun onStop() {
        super.onStop()
        if (!isInPictureInPictureMode && viewModel.uiState.value.roomCode != null) {
            viewModel.setBackgroundVideoPaused(true)
        }
    }

    override fun onStart() {
        super.onStart()
        if (viewModel.uiState.value.roomCode != null) {
            viewModel.setBackgroundVideoPaused(false)
        }
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        // Em PiP a janela é pequena: não faz sentido reconfigurar a captura por
        // causa dela (e a rotação reportada não é a da tela cheia).
        if (isInPictureInPictureMode) return
        val preset = viewModel.uiState.value.qualityPreset
        val isLandscape = newConfig.orientation == Configuration.ORIENTATION_LANDSCAPE
        val (w, h) = captureDimensions(preset, isLandscape)
        viewModel.updateCaptureOrientation(w, h)
    }

    private fun toggleFullscreen() {
        isFullscreen = !isFullscreen
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        if (isFullscreen) {
            requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            controller.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            controller.hide(WindowInsetsCompat.Type.systemBars())
        } else {
            requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            controller.show(WindowInsetsCompat.Type.systemBars())
        }
    }

    private fun isLandscapeScreen(): Boolean {
        val rotation = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            display?.rotation ?: Surface.ROTATION_0
        } else {
            @Suppress("DEPRECATION")
            windowManager.defaultDisplay.rotation
        }
        return rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270
    }

    private fun hasPermission(permission: String): Boolean =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private fun requestScreenShare(includeMic: Boolean) {
        // Evita dois pedidos de consentimento em sequência (o token do
        // MediaProjection só pode ser usado uma vez).
        if (isRequestingCapture) return
        val state = viewModel.uiState.value
        if (state.roomCode == null || state.isLocalStreaming || state.isStartingStream) return

        isRequestingCapture = true
        includeMicrophone = includeMic
        if (includeMic && !hasPermission(Manifest.permission.RECORD_AUDIO)) {
            microphonePermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
            return
        }
        requestNotificationThenConsent()
    }

    private fun requestNotificationThenConsent() {
        if (!isRequestingCapture) return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            !hasPermission(Manifest.permission.POST_NOTIFICATIONS)
        ) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            return
        }
        launchScreenCaptureConsent()
    }

    private fun launchScreenCaptureConsent() {
        if (!isRequestingCapture) return
        val projectionManager =
            getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        screenCaptureLauncher.launch(projectionManager.createScreenCaptureIntent())
    }

    private fun requestCameraShare() {
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            viewModel.startCameraShare()
        } else {
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }
}

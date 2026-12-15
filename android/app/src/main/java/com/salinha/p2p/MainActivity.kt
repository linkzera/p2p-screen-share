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
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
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

class MainActivity : ComponentActivity() {
    private val viewModel: RoomViewModel by viewModels()

    private var isFullscreen by mutableStateOf(false)
    private var isInPip by mutableStateOf(false)

    private val screenCaptureLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        if (result.resultCode == Activity.RESULT_OK && result.data != null) {
            viewModel.startScreenShare(result.data!!)
        }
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
        if (hasActiveLive && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val params = PictureInPictureParams.Builder()
                .setAspectRatio(Rational(16, 9))
                .build()
            enterPictureInPictureMode(params)
        }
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
        val preset = viewModel.uiState.value.qualityPreset
        val isLandscape = newConfig.orientation == Configuration.ORIENTATION_LANDSCAPE
        val w = if (isLandscape) preset.width else preset.height
        val h = if (isLandscape) preset.height else preset.width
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

    private fun requestScreenShare() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val granted = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                return
            }
        }
        launchScreenCaptureConsent()
    }

    private fun launchScreenCaptureConsent() {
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

package com.nodelike.sikemux.app

import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.fragment.app.FragmentActivity
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.nodelike.sikemux.core.LocalOrgLogos
import com.nodelike.sikemux.design.LocalToast
import com.nodelike.sikemux.design.SikemuxPalette
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.dictate.dictateIntent
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.DictateRequest
import com.nodelike.sikemux.voice.LocalVoiceStage
import com.nodelike.sikemux.voice.VoiceUiState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

class MainActivity : FragmentActivity() {
    private val container: AppContainer
        get() = (application as SikemuxApp).container

    private var voiceStage by mutableStateOf<VoiceUiState?>(null)
    private var stagePalette by mutableStateOf(SikemuxPalette.Standard)

    private val callSecretActive = MutableStateFlow(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            window.frameRateBoostOnTouchEnabled = true
            window.isFrameRatePowerSavingsBalanced = true
        }
        handleIncomingIntent(intent)
        container.startUpdatesIfNeeded()
        observeWindowSecurity()
        observeWindowKeepScreenOn()

        setContent {
            CompositionLocalProvider(
                LocalHaptics provides Haptics.current(),
                LocalOrgLogos provides container.orgLogos,
                LocalToast provides container.toast,
                LocalVoiceStage provides voiceStage,
            ) {
                SikemuxTheme(palette = stagePalette) {
                    RootScreen(
                        container = container,
                        activity = this@MainActivity,
                        onCallSecure = { secret -> callSecretActive.value = secret },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIncomingIntent(intent)
    }

    override fun onResume() {
        super.onResume()
        container.setForegroundActivity(this)
        container.providerSignIn.resumed()
        container.serverRegistry.resumedOidc()
        if (!container.showcaseMode.value) {
            container.lockStore.onAppForeground()
            container.serverRegistry.foregroundAll()
            container.updateController.onForegroundResume()
            container.syncNotifications()
        }
        container.hostForeground.hold(this, true)
    }

    override fun onPause() {
        container.clearForegroundActivity(this)
        if (!container.showcaseMode.value) {
            container.lockStore.onAppInactive()
        }
        super.onPause()
    }

    override fun onStop() {
        if (!container.showcaseMode.value) {
            container.lockStore.onAppBackground()
            container.serverRegistry.backgroundAll()
        }
        container.hostForeground.hold(this, false)
        super.onStop()
    }

    private fun handleIncomingIntent(intent: Intent?) {
        val showcase = ShowcaseHarness.parseIntent(this, intent)
        if (showcase != null) {
            voiceStage = showcase.voice
            stagePalette = SikemuxPalette.fromPublished(showcase.palette)
            (application as SikemuxApp).dictateStage = showcase.dictate
            container.enterShowcase(showcase)
            if (showcase.dictate?.sheet != null) startActivity(dictateIntent(this, DictateRequest()))
            return
        }
        val uri = intent?.data ?: return
        if (container.providerSignIn.handBack(uri)) return
        if (container.serverRegistry.handBackOidc(uri)) return
        container.router.openUri(uri)
    }

    private fun observeWindowSecurity() {
        lifecycleScope.launch {
            combine(container.lockStore.state, callSecretActive) { lockState, secret ->
                lockState.on || secret
            }.collect { secure ->
                if (secure) {
                    window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
                } else {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
                }
            }
        }
    }

    private fun observeWindowKeepScreenOn() {
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.RESUMED) {
                try {
                    container.voiceStore.state
                        .map { it.keepsScreenAwake }
                        .distinctUntilChanged()
                        .collect { awake ->
                            if (awake) {
                                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                            } else {
                                window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                            }
                        }
                } finally {
                    window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                }
            }
        }
    }
}

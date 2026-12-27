package com.nodelike.sikemux.dictate

import android.Manifest
import android.app.KeyguardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.initializer
import androidx.lifecycle.viewmodel.viewModelFactory
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.DictateRequest
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** Listens the moment it opens, over the lock screen too, and leaves the words in a chat's composer. */
class DictateActivity : ComponentActivity() {
    private val deps by lazy { (application as DictateGraph).dictateDeps }
    private val model by viewModels<DictateModel> { viewModelFactory { initializer { DictateModel(deps) } } }
    private val keyguard by lazy { getSystemService(KeyguardManager::class.java) }
    private val askForMic = registerForActivityResult(ActivityResultContracts.RequestPermission(), ::micAnswered)

    private var pending: DictateRequest? = null
    private var staged: DictateUiState? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val clear = SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
        enableEdgeToEdge(clear, clear)
        showOverLockScreen()
        staged = deps.stage()?.sheet
        if (savedInstanceState == null) pending = intent.dictateRequest()
        if (staged == null) {
            hideFromScreenshots(true)
            lifecycleScope.launch { model.effects.collect(::follow) }
            lifecycleScope.launch { repeatOnLifecycle(Lifecycle.State.STARTED) { guardScreenshots() } }
            lifecycleScope.launch { repeatOnLifecycle(Lifecycle.State.STARTED) { keepScreenOnWhileHearing() } }
        }
        setContent { Content() }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        pending = intent.dictateRequest()
    }

    override fun onStart() {
        super.onStart()
        if (staged != null) return
        model.shown(phoneLocked)
        if (!allowed(Manifest.permission.RECORD_AUDIO)) {
            model.micMissing(denied = false)
            if (pending != null) requestMic()
        }
    }

    override fun onResume() {
        super.onResume()
        if (staged != null) return
        if (phoneLocked) deps.plumbing.oemStore.markLockScreenDictateStarted()
        if (!allowed(Manifest.permission.RECORD_AUDIO)) return
        model.phoneLockChanged(phoneLocked)
        val next = pending ?: if (model.state.value.step is DictateStep.NeedsMic) intent.dictateRequest() else null
        pending = null
        if (next == null) return
        Haptics.current().select()
        model.start(next)
    }

    override fun onStop() {
        super.onStop()
        if (staged == null && !isChangingConfigurations) model.left()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && staged == null) model.phoneLockChanged(phoneLocked)
    }

    private val phoneLocked: Boolean
        get() = keyguard.isKeyguardLocked

    @Composable
    private fun Content() {
        val live by model.state.collectAsState()
        val state = staged ?: live
        val actions = remember { actions() }
        CompositionLocalProvider(LocalHaptics provides Haptics.current()) {
            SikemuxTheme {
                deps.hostTheme(state.target?.core) {
                    BackHandler { goBack(state) }
                    DictateSheet(state, actions, still = staged != null)
                }
            }
        }
    }

    private fun actions() =
        DictateActions(
            stop = ::stop,
            discard = model::discard,
            pick = model::pick,
            retry = model::retry,
            startAgain = model::startAgain,
            unlock = ::unlock,
            allowMic = ::requestMic,
            openMicSettings = ::openMicSettings,
            openApp = ::openApp,
            close = ::finish,
        )

    private fun follow(effect: DictateEffect) {
        when (effect) {
            DictateEffect.OpenApp -> openApp()
            DictateEffect.Close -> finish()
        }
    }

    private fun openApp() =
        whenUnlocked {
            deps.openApp(this)
            finish()
        }

    // The words are written up while the person unlocks, so neither waits for the other.
    private fun stop() {
        model.stop()
        if (phoneLocked) unlock()
    }

    private fun goBack(state: DictateUiState) {
        when {
            state.step == DictateStep.Recording -> stop()
            state.holdsWords -> moveTaskToBack(true)
            else -> finish()
        }
    }

    private fun unlock() = whenUnlocked { model.phoneLockChanged(false) }

    private fun whenUnlocked(then: () -> Unit) {
        if (!phoneLocked) return then()
        keyguard.requestDismissKeyguard(
            this,
            object : KeyguardManager.KeyguardDismissCallback() {
                override fun onDismissSucceeded() = then()

                override fun onDismissCancelled() = model.phoneLockChanged(phoneLocked)

                override fun onDismissError() = model.phoneLockChanged(phoneLocked)
            },
        )
    }

    private fun requestMic() = whenUnlocked { askForMic.launch(Manifest.permission.RECORD_AUDIO) }

    private fun micAnswered(granted: Boolean) {
        if (!granted) model.micMissing(denied = !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO))
    }

    private fun openMicSettings() =
        whenUnlocked {
            startActivity(
                Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", packageName, null)),
            )
        }

    private fun allowed(permission: String) =
        ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

    private fun showOverLockScreen() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
            setTurnScreenOn(true)
        }
    }

    private suspend fun guardScreenshots() =
        combine(model.state, deps.lockStore.state) { now, lock -> now.hidden || lock.on }
            .collect(::hideFromScreenshots)

    private suspend fun keepScreenOnWhileHearing() {
        val screenOn = WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON
        try {
            model.state
                .map { it.step.hearing }
                .distinctUntilChanged()
                .collect { hearing -> window.setFlags(if (hearing) screenOn else 0, screenOn) }
        } finally {
            window.clearFlags(screenOn)
        }
    }

    private fun hideFromScreenshots(hidden: Boolean) {
        val secure = WindowManager.LayoutParams.FLAG_SECURE
        window.setFlags(if (hidden) secure else 0, secure)
    }
}

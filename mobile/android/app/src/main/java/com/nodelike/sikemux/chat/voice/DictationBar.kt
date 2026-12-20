package com.nodelike.sikemux.chat.voice

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.IconActionButton
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics

private const val BARS = 28
private const val MIN_BAR = 0.12f
private const val DISABLED_ALPHA = 0.4f

// A dictation into whatever `read` and `write` hold, released with the screen and finished when the app goes away.
@Composable
fun rememberDictation(
    key: Any,
    read: () -> String,
    write: (String) -> Unit,
    onProblem: (String) -> Unit,
): Dictation {
    val context = LocalContext.current
    val reading by rememberUpdatedState(read)
    val writing by rememberUpdatedState(write)
    val telling by rememberUpdatedState(onProblem)
    val dictation =
        remember(key) {
            val engine = AndroidSpeechInputEngine(context.applicationContext)
            Dictation(engine, read = { reading() }, write = { writing(it) }, onProblem = { telling(it) })
        }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(dictation, lifecycle) {
        val leaving = LifecycleEventObserver { _, event -> if (event == Lifecycle.Event.ON_STOP) dictation.done() }
        lifecycle.addObserver(leaving)
        onDispose {
            lifecycle.removeObserver(leaving)
            dictation.release()
        }
    }
    return dictation
}

// The composer's mic: asks for the microphone the first time, and says why it cannot listen when it cannot.
@Composable
fun MicButton(
    dictation: Dictation,
    onProblem: (String) -> Unit,
    enabled: Boolean = true,
) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val context = LocalContext.current
    val start = {
        haptics.select()
        dictation.start()
    }
    val asking =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            when {
                granted -> start()
                context.mayAskAgain() -> onProblem("Sikemux needs microphone access to listen.")
                else -> onProblem("Microphone access is off. Turn it on in Settings, Apps, Sikemux, Permissions.")
            }
        }
    val usable = enabled && dictation.available
    IconActionButton(
        onClick = {
            when {
                !dictation.available -> onProblem("Speech recognition is not available on this phone.")
                context.hasMic() -> start()
                else -> asking.launch(Manifest.permission.RECORD_AUDIO)
            }
        },
        contentDescription = "Dictate",
        enabled = enabled,
        tint = palette.inkDim,
        modifier = Modifier.size(width = 32.dp, height = 34.dp).alpha(if (usable) 1f else DISABLED_ALPHA),
    ) { BrandMark(PhoneIcons.Mic, size = 17.dp) }
}

// Stands in for the composer's bar while the person speaks: Cancel, the voice's level, and Done.
@Composable
fun DictationBar(dictation: Dictation) {
    val palette = SikemuxTheme.palette
    val haptics = LocalHaptics.current
    val listening = dictation.state as? VoiceInputState.Listening
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(top = SikemuxSpace.s1),
    ) {
        IconActionButton(
            onClick = {
                haptics.askDeny()
                dictation.cancel()
            },
            contentDescription = "Cancel dictation",
            tint = palette.inkDim,
            modifier = Modifier.size(width = 32.dp, height = 34.dp),
        ) { BrandMark(PhoneIcons.Close, size = 16.dp) }
        Waveform(
            level = listening?.rmsLevel ?: 0f,
            modifier = Modifier.weight(1f).height(22.dp),
        )
        Text("Listening", style = SikemuxTheme.typography.ui(12.5f), color = palette.inkDim)
        Box(
            contentAlignment = Alignment.Center,
            modifier =
                Modifier
                    .size(34.dp)
                    .clip(CircleShape)
                    .background(palette.ink)
                    .clickable(role = Role.Button) {
                        haptics.select()
                        dictation.done()
                    }.semantics { contentDescription = "Done dictating" },
        ) {
            Icon(PhoneIcons.Check, contentDescription = null, tint = palette.ground, modifier = Modifier.size(16.dp))
        }
    }
}

// The last few loudness readings, newest on the right, kept in one array so drawing allocates nothing.
@Stable
private class Levels {
    val bars = FloatArray(BARS)
    var head = 0
    var tick by mutableIntStateOf(0)

    fun push(level: Float) {
        bars[head] = level
        head = (head + 1) % BARS
        tick += 1
    }
}

@Composable
private fun Waveform(
    level: Float,
    modifier: Modifier = Modifier,
) {
    val color = SikemuxTheme.palette.accent
    val levels = remember { Levels() }
    SideEffect { levels.push(level) }
    Canvas(modifier) {
        levels.tick
        val gap = 3.dp.toPx()
        val width = ((size.width - gap * (BARS - 1)) / BARS).coerceAtLeast(1f)
        val radius = CornerRadius(width / 2, width / 2)
        for (i in 0 until BARS) {
            val value = levels.bars[(levels.head + i) % BARS].coerceAtLeast(MIN_BAR)
            val height = size.height * value
            drawRoundRect(
                color = color,
                topLeft = Offset(i * (width + gap), (size.height - height) / 2),
                size = Size(width, height),
                cornerRadius = radius,
                alpha = 0.35f + 0.65f * (i + 1) / BARS,
            )
        }
    }
}

private fun Context.hasMic(): Boolean =
    ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

// False once the person has said no for good, when Android stops showing the question.
private fun Context.mayAskAgain(): Boolean {
    var context: Context? = this
    while (context is ContextWrapper) {
        if (context is Activity) {
            return ActivityCompat.shouldShowRequestPermissionRationale(context, Manifest.permission.RECORD_AUDIO)
        }
        context = context.baseContext
    }
    return false
}

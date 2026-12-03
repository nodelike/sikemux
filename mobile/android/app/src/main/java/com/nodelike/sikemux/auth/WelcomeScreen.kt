package com.nodelike.sikemux.auth

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredHeight
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.BrandMarks
import com.nodelike.sikemux.design.LocalAnimationsActive
import com.nodelike.sikemux.design.PaneBackdrop
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.WorkingSquares
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.launch

@Composable
fun WelcomeScreen(
    store: AccountStore,
    providers: ProviderSignIn,
    onEmail: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val activity = LocalContext.current.activity()
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf<SignInProvider?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }

    fun start(provider: SignInProvider) {
        if (busy != null || activity == null) return
        haptics.select()
        busy = provider
        problem = null
        scope.launch {
            val ok = attempt({ problem = it }) { providers.start(activity, provider) }
            if (!ok && problem != null) haptics.errorReject()
            busy = null
        }
    }

    Box(Modifier.fillMaxSize().background(palette.ground)) {
        PaneBackdrop(Modifier.fillMaxSize())
        Column(Modifier.fillMaxSize().systemBarsPadding()) {
            Reel()
            Column(
                verticalArrangement = Arrangement.Bottom,
                modifier = Modifier.weight(1f).fillMaxWidth().padding(horizontal = SikemuxSpace.s6),
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(9.dp),
                ) {
                    SikemuxMark(size = 22.dp)
                    Text("Sikemux", style = typography.ui(15f, FontWeight.SemiBold), color = palette.ink)
                }
                Text(
                    "Your agents,\non your phone.",
                    style =
                        typography
                            .ui(34f, FontWeight.SemiBold)
                            .copy(letterSpacing = (-1.2).sp, lineHeight = 38.sp),
                    color = palette.ink,
                    modifier = Modifier.padding(top = 18.dp),
                )
            }
            Column(
                verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .padding(horizontal = SikemuxSpace.s4)
                        .padding(top = 28.dp, bottom = SikemuxSpace.s4),
            ) {
                FoldWaitingNote(store)
                Provider(SignInProvider.Google, "Continue with Google", BrandMarks.google, busy, ::start)
                Provider(SignInProvider.GitHub, "Continue with GitHub", BrandMarks.github, busy, ::start)
                Provider(SignInProvider.Microsoft, "Continue with Microsoft", BrandMarks.microsoft, busy, ::start)
                Provider(SignInProvider.Apple, "Continue with Apple", BrandMarks.apple, busy, ::start)
                Box(
                    contentAlignment = Alignment.Center,
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .heightIn(min = 44.dp)
                            .clickable(enabled = busy == null) {
                                haptics.select()
                                onEmail()
                            },
                ) {
                    Text(
                        "Continue with email",
                        style = typography.ui(15f, FontWeight.Medium),
                        color = palette.secondary,
                        textAlign = TextAlign.Center,
                    )
                }
                problem?.let { ProblemLine(it, centred = true) }
            }
        }
    }
}

@Composable
private fun Provider(
    provider: SignInProvider,
    title: String,
    mark: ImageVector,
    busy: SignInProvider?,
    onStart: (SignInProvider) -> Unit,
) {
    ActionButton(
        title = title,
        onClick = { onStart(provider) },
        busy = busy == provider,
        enabled = busy == null || busy == provider,
        leadingIcon = { BrandMark(mark) },
    )
}

@Composable
fun FoldWaitingNote(store: AccountStore) {
    val state by store.state.collectAsState()
    val waiting = (state as? AccountState.SignedOut)?.waiting ?: return
    val palette = SikemuxTheme.palette
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(bottom = SikemuxSpace.s2),
    ) {
        Text(
            waiting.words,
            style = SikemuxTheme.typography.body,
            color = palette.secondary,
            textAlign = TextAlign.Center,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2),
        )
        Text(
            "Cancel",
            style = SikemuxTheme.typography.meta,
            color = palette.secondary,
            modifier = Modifier.clickable(onClick = store::dropFold).padding(SikemuxSpace.s2),
        )
    }
}

private enum class ReelState { Working, Needs, Done }

private class ReelLine(
    val mark: ImageVector,
    val title: String,
    val place: String,
    val doing: String,
    val state: ReelState,
)

private val reelLines by lazy {
    listOf(
        ReelLine(PhoneIcons.Claude, "Tighten the rail spacing", "sikemux", "Editing…", ReelState.Working),
        ReelLine(
            PhoneIcons.Codex,
            "Fix the flaky PTY replay test",
            "sikemux",
            "Running a command…",
            ReelState.Working,
        ),
        ReelLine(PhoneIcons.Claude, "Remote pairing screen", "sikemux", "Needs input", ReelState.Needs),
        ReelLine(PhoneIcons.Hermes, "Release notes for v0.4.3", "sikemux-front", "Done", ReelState.Done),
        ReelLine(PhoneIcons.OpenCode, "Why does the shader dim the rail", "sikemux", "Thinking…", ReelState.Working),
        ReelLine(PhoneIcons.Codex, "Download size on the hero", "sikemux-front", "Reading…", ReelState.Working),
    )
}

private val REEL_ROW = 56.dp
private const val REEL_PERIOD_MS = 26_000

// The rail drifting past, showing what the app is for before there is anything of the person's to show.
@Composable
private fun Reel() {
    val animate = LocalAnimationsActive.current && !SikemuxTheme.reducedMotion
    val palette = SikemuxTheme.palette
    val progressState =
        if (animate) {
            val drift = rememberInfiniteTransition(label = "reel")
            drift.animateFloat(
                initialValue = 0f,
                targetValue = 1f,
                animationSpec =
                    infiniteRepeatable(tween(REEL_PERIOD_MS, easing = LinearEasing), RepeatMode.Restart),
                label = "reelDrift",
            )
        } else {
            null
        }
    val totalHeight = REEL_ROW * reelLines.size * 2
    Box(
        contentAlignment = Alignment.TopStart,
        modifier =
            Modifier
                .fillMaxWidth()
                .height(340.dp)
                .padding(horizontal = SikemuxSpace.s4)
                .padding(top = SikemuxSpace.s2)
                .clipToBounds()
                .clearAndSetSemantics {},
    ) {
        Column(
            Modifier
                .fillMaxWidth()
                .requiredHeight(totalHeight)
                .graphicsLayer {
                    translationY = -(progressState?.value ?: 0f) * REEL_ROW.toPx() * reelLines.size
                },
        ) {
            repeat(2) { reelLines.forEach { ReelRow(it) } }
        }
        Fade(top = true, palette.ground)
        Fade(top = false, palette.ground)
    }
}

@Composable
private fun BoxScope.Fade(
    top: Boolean,
    ground: Color,
) {
    val colours = if (top) listOf(ground, Color.Transparent) else listOf(Color.Transparent, ground)
    Box(
        Modifier
            .align(if (top) Alignment.TopCenter else Alignment.BottomCenter)
            .fillMaxWidth()
            .height(110.dp)
            .background(Brush.verticalGradient(colours)),
    )
}

@Composable
private fun ReelRow(line: ReelLine) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier = Modifier.fillMaxWidth().height(REEL_ROW).padding(horizontal = SikemuxSpace.s2h),
    ) {
        Icon(line.mark, contentDescription = null, tint = Color.Unspecified, modifier = Modifier.size(22.dp))
        Column(Modifier.weight(1f)) {
            Text(
                line.title,
                style = typography.row,
                color = palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Icon(PhoneIcons.DrawnFolders, null, tint = palette.live, modifier = Modifier.size(11.dp))
                Text(
                    "${line.place} · ${line.doing}",
                    style = typography.ui(12.5f),
                    color = palette.tertiary,
                    maxLines = 1,
                )
            }
        }
        Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) {
            when (line.state) {
                ReelState.Working -> WorkingSquares()
                ReelState.Needs -> Box(Modifier.size(8.dp).background(palette.warn, CircleShape))
                ReelState.Done -> Box(Modifier.size(8.dp).background(palette.accent, CircleShape))
            }
        }
    }
}

fun Context.activity(): Activity? {
    var here: Context? = this
    while (here is ContextWrapper) {
        if (here is Activity) return here
        here = here.baseContext
    }
    return null
}

package com.nodelike.sikemux.app

import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.AgentInlinePill
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.ImageInlinePill
import com.nodelike.sikemux.design.PaneBackdrop
import com.nodelike.sikemux.design.SectionLabel
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.ShimmerText
import com.nodelike.sikemux.design.SikemuxMark
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.haptics.LocalHaptics

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        setContent {
            CompositionLocalProvider(LocalHaptics provides Haptics.current()) {
                SikemuxTheme {
                    FoundationShell()
                }
            }
        }
    }
}

private enum class ShellTab {
    Agents,
    Terminals,
    Asks,
    Artifacts,
}

@Composable
private fun FoundationShell() {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    var activeTab by remember { mutableStateOf(ShellTab.Agents) }
    val tabs =
        remember {
            TrackOptions(
                listOf(
                    TrackOption(ShellTab.Agents, "Agents"),
                    TrackOption(ShellTab.Terminals, "Terminals"),
                    TrackOption(ShellTab.Asks, "Asks"),
                    TrackOption(ShellTab.Artifacts, "Artifacts"),
                ),
            )
        }

    Box(
        modifier =
            Modifier
                .fillMaxSize()
                .background(palette.ground),
    ) {
        PaneBackdrop()
        Column(
            modifier =
                Modifier
                    .fillMaxSize()
                    .safeDrawingPadding()
                    .padding(horizontal = SikemuxSpace.s4, vertical = SikemuxSpace.s3),
        ) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2h),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SikemuxMark(size = 22.dp, tint = palette.ink)
                Text(
                    text = "Sikemux",
                    style = typography.heading,
                    color = palette.ink,
                )
            }
            Spacer(modifier = Modifier.height(SikemuxSpace.s4))
            SegmentedTrack(
                options = tabs,
                selectedValue = activeTab,
                onSelect = { tab ->
                    activeTab = tab
                    haptics.tabSwitch()
                },
            )
            SectionLabel(text = "Native Foundation")
            Row(
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1h),
            ) {
                AgentInlinePill(agentName = "Chief")
                ImageInlinePill(index = 1)
            }
            ShimmerText(
                text = "Aura Noir · 120Hz · AGSL · X-Axis LRA",
                style = typography.meta,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
            )
            Spacer(modifier = Modifier.weight(1f))
            ActionButton(
                title = "Continue",
                kind = ButtonKind.Primary,
                onClick = { haptics.askApprove() },
                modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

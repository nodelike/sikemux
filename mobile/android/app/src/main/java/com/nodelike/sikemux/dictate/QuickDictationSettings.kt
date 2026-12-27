package com.nodelike.sikemux.dictate

import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.InsetSectionLabel
import com.nodelike.sikemux.design.InsetSwitchRow
import com.nodelike.sikemux.design.LocalToast
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.voice.OemDictationEnv
import com.nodelike.sikemux.voice.OemDictationState
import com.nodelike.sikemux.voice.OemFamily
import com.nodelike.sikemux.voice.PinnedDictationProject
import com.nodelike.sikemux.voice.ResolvedDictationTarget

private enum class ProjectChooser { Default, Shortcut }

/** The Quick dictation part of Voice settings: every way to start talking without opening the app. */
@Composable
fun QuickDictationSettings(deps: DictateDeps) {
    val context = LocalContext.current
    val paired by deps.hub.paired.collectAsState()
    val snapshots by deps.hub.snapshots.collectAsState()
    val projects = remember(paired, snapshots) { deps.plumbing.projects() }
    var looks by remember { mutableIntStateOf(0) }
    var oem by remember { mutableStateOf(deps.stage()?.oem) }
    var pinned by remember { mutableStateOf(deps.plumbing.targetPrefs.getPinnedProject()) }
    var choosing by remember { mutableStateOf<ProjectChooser?>(null) }

    // Permissions are changed in Android's own settings, so look again on every return.
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { looks++ }
    LaunchedEffect(looks) {
        oem = deps.stage()?.oem ?: deps.plumbing.oemStore.snapshot(context, OemDictationEnv.detect())
    }

    val phone = oem
    InsetSectionLabel(text = "Quick dictation", first = true)
    if (phone?.profile?.family == OemFamily.XIAOMI_HYPEROS) {
        HyperOsCard(phone, Modifier.padding(bottom = SikemuxSpace.s2h))
    }
    InsetCard {
        TileRow(looks)
        InsetDivider(insetStart = SikemuxSpace.s3h)
        MicShortcutRow(phone, onChanged = { looks++ })
        InsetDivider(insetStart = SikemuxSpace.s3h)
        DefaultProjectRow(pinned, projects, onOpen = { choosing = ProjectChooser.Default })
        if (DictateShortcuts.supported(context)) {
            InsetDivider(insetStart = SikemuxSpace.s3h)
            HomeShortcutRow(phone, enabled = projects.isNotEmpty(), onOpen = { choosing = ProjectChooser.Shortcut })
        }
    }

    when (choosing) {
        ProjectChooser.Default ->
            DefaultProjectSheet(pinned, projects, onClose = { choosing = null }) { next ->
                if (next == null) {
                    deps.plumbing.targetPrefs.clearPinnedProject()
                } else {
                    deps.plumbing.targetPrefs.setPinnedProject(next)
                }
                pinned = next
                choosing = null
                WideMicWidget.redraw(context)
            }
        ProjectChooser.Shortcut -> ShortcutSheet(projects, context) { choosing = null }
        null -> Unit
    }
}

@Composable
private fun TileRow(looks: Int) {
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val toast = LocalToast.current
    var added by remember(looks) { mutableStateOf(DictateTile.isAdded(context)) }
    InsetActionRow(
        title = "Quick Settings tile",
        detail = {
            RowDetail(
                if (added || DictateTile.canAsk) {
                    "Swipe down and tap Dictate, even on the lock screen."
                } else {
                    "Swipe down twice, tap the pencil, then drag Dictate up."
                },
            )
        },
        end = {
            when {
                added -> StatusText("Added")
                DictateTile.canAsk ->
                    SikemuxChip(
                        title = "Add",
                        onClick = {
                            haptics.select()
                            DictateTile.askToAdd(context) {
                                added = it
                                if (it) toast.show("Dictate tile added")
                            }
                        },
                    )
            }
        },
    )
}

@Composable
private fun MicShortcutRow(
    phone: OemDictationState?,
    onChanged: () -> Unit,
) {
    val context = LocalContext.current
    val haptics = LocalHaptics.current
    val toast = LocalToast.current
    InsetSwitchRow(
        title = "Sikemux Mic shortcut",
        checked = phone?.quickDictateAliasEnabled == true,
        enabled = phone != null,
        onCheckedChange = { on ->
            haptics.select()
            if (!OemDictationEnv.setQuickDictateAliasEnabled(context, on)) {
                toast.show("Couldn't change the shortcut", done = false)
            }
            onChanged()
        },
        detail = { RowDetail(triggerHint(phone?.profile?.family)) },
    )
}

private fun triggerHint(family: OemFamily?): String =
    when (family) {
        OemFamily.XIAOMI_HYPEROS -> "Adds a mic icon you can put in Quick Ball or the Sidebar."
        OemFamily.SAMSUNG -> "Adds a mic icon. Set Side button, double press to open it."
        OemFamily.PIXEL -> "Adds a mic icon. Set Quick Tap to open it."
        OemFamily.ONEPLUS -> "Adds a mic icon. Set a screen-off gesture to open it."
        else -> "Adds a mic icon to your apps that starts dictation."
    }

@Composable
private fun DefaultProjectRow(
    pinned: PinnedDictationProject?,
    projects: List<ResolvedDictationTarget>,
    onOpen: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val name = pinned?.let { pin -> projects.find { it.isPinned(pin) }?.projectName ?: pin.projectName }
    InsetActionRow(
        title = "Default project",
        onClick = {
            haptics.tabSwitch()
            onOpen()
        },
        end = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h),
            ) {
                StatusText(name ?: "Last used")
                BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary)
            }
        },
    )
}

@Composable
private fun HomeShortcutRow(
    phone: OemDictationState?,
    enabled: Boolean,
    onOpen: () -> Unit,
) {
    val haptics = LocalHaptics.current
    InsetActionRow(
        title = "Add a project to the home screen",
        enabled = enabled,
        onClick = {
            haptics.tabSwitch()
            onOpen()
        },
        detail = {
            RowDetail(
                when {
                    !enabled -> "Projects show here once a host connects."
                    phone?.profile?.family == OemFamily.XIAOMI_HYPEROS ->
                        "Allow Home screen shortcuts in the permissions above first."
                    else -> "One tap to dictate to that project's @Chief."
                },
            )
        },
        end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
    )
}

@Composable
internal fun StatusText(text: String) {
    Text(
        text = text,
        style = SikemuxTheme.typography.ui(13f),
        color = SikemuxTheme.palette.tertiary,
        maxLines = 1,
        overflow = TextOverflow.Ellipsis,
    )
}

@Composable
private fun DefaultProjectSheet(
    pinned: PinnedDictationProject?,
    projects: List<ResolvedDictationTarget>,
    onClose: () -> Unit,
    onPick: (PinnedDictationProject?) -> Unit,
) {
    val haptics = LocalHaptics.current
    ProjectsSheet("Default project", onClose) {
        ProjectChoice("Last used", "The project you opened most recently", chosen = pinned == null) {
            haptics.select()
            onPick(null)
        }
        projects.forEach { project ->
            InsetDivider(insetStart = SikemuxSpace.s3h)
            ProjectChoice(project.projectName, project.hostName, chosen = pinned?.let(project::isPinned) == true) {
                haptics.select()
                onPick(PinnedDictationProject(project.core, project.projectId, project.projectName))
            }
        }
    }
}

@Composable
private fun ShortcutSheet(
    projects: List<ResolvedDictationTarget>,
    context: Context,
    onClose: () -> Unit,
) {
    val haptics = LocalHaptics.current
    val toast = LocalToast.current
    ProjectsSheet("Add to home screen", onClose) {
        projects.forEachIndexed { index, project ->
            if (index > 0) InsetDivider(insetStart = SikemuxSpace.s3h)
            ProjectChoice(project.projectName, project.hostName, chosen = false) {
                haptics.select()
                val asked = DictateShortcuts.pin(context, project)
                if (!asked) toast.show("Your home screen refused the shortcut", done = false)
                onClose()
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ProjectsSheet(
    title: String,
    onClose: () -> Unit,
    rows: @Composable () -> Unit,
) {
    SikemuxSheet(
        onDismissRequest = onClose,
        header = {
            Text(
                text = title,
                style = SikemuxTheme.typography.ui(17f),
                color = SikemuxTheme.palette.ink,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s5, vertical = SikemuxSpace.s3h),
            )
        },
    ) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) { InsetCard { rows() } }
    }
}

private fun ResolvedDictationTarget.isPinned(pin: PinnedDictationProject): Boolean =
    core == pin.core && projectId == pin.projectId

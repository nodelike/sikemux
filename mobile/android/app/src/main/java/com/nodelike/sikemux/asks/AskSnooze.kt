package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.SnoozePreset
import com.nodelike.sikemux.core.problemOf
import com.nodelike.sikemux.design.Hairline
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.Haptics
import com.nodelike.sikemux.home.SnoozePresetRows
import com.nodelike.sikemux.home.formatClockShort
import kotlinx.coroutines.CancellationException
import java.util.Calendar

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AskSnoozeSheet(
    store: CallStore,
    core: String,
    onDismiss: () -> Unit,
    onPick: (Long) -> Unit,
    nextDeckAtMs: Long? = null,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    var presets by remember(core) { mutableStateOf<List<SnoozePreset>>(emptyList()) }
    var failed by remember(core) { mutableStateOf<String?>(null) }
    var customOpen by remember { mutableStateOf(false) }
    var customDayOffset by remember { mutableIntStateOf(0) }
    var customHour by remember { mutableIntStateOf(14) }
    var customMinute by remember { mutableIntStateOf(0) }

    LaunchedEffect(core) {
        try {
            presets = store.askSnoozePresets(core)
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (error: Exception) {
            failed = problemOf(error)
        }
    }

    val combinedPresets =
        remember(presets, nextDeckAtMs) {
            buildList {
                if (nextDeckAtMs != null && nextDeckAtMs > System.currentTimeMillis()) {
                    add(SnoozePreset(label = "Next deck", until = nextDeckAtMs))
                }
                addAll(presets)
            }.distinctBy { it.label }
        }

    SikemuxSheet(onDismissRequest = onDismiss) {
        Text(
            text = "Snooze this ask",
            style = typography.ui(16f, FontWeight.SemiBold),
            color = palette.ink,
            modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1),
        )
        Column(modifier = Modifier.padding(top = SikemuxSpace.s1)) {
            SnoozePresetRows(presets = combinedPresets, onPick = onPick)
            Hairline(modifier = Modifier.padding(vertical = SikemuxSpace.s1))
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier =
                    Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(SikemuxRadius.rowPress))
                        .clickable(role = Role.Button) {
                            Haptics.select()
                            customOpen = !customOpen
                        }.padding(horizontal = SikemuxSpace.s2h, vertical = SikemuxSpace.s2h),
            ) {
                Text(text = "Custom day and time", style = typography.ui(15f), color = palette.inkDim)
                Spacer(modifier = Modifier.weight(1f))
                Text(text = if (customOpen) "Hide" else "Pick", style = typography.meta, color = palette.accent)
            }
            if (customOpen) {
                CustomSnoozePicker(
                    dayOffset = customDayOffset,
                    hour = customHour,
                    minute = customMinute,
                    onDay = { customDayOffset = it },
                    onHour = { customHour = it },
                    onMinute = { customMinute = it },
                    onConfirm = {
                        val until = computeCustomSnoozeMs(customDayOffset, customHour, customMinute)
                        onPick(until)
                    },
                )
            }
        }
        failed?.let {
            Text(
                text = it,
                style = typography.meta,
                color = palette.danger,
                modifier = Modifier.padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s2),
            )
        }
    }
}

@Composable
private fun CustomSnoozePicker(
    dayOffset: Int,
    hour: Int,
    minute: Int,
    onDay: (Int) -> Unit,
    onHour: (Int) -> Unit,
    onMinute: (Int) -> Unit,
    onConfirm: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val targetMs = remember(dayOffset, hour, minute) { computeCustomSnoozeMs(dayOffset, hour, minute) }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s2, vertical = SikemuxSpace.s1)
                .clip(RoundedCornerShape(SikemuxRadius.row))
                .background(palette.sunken)
                .border(1.dp, palette.border, RoundedCornerShape(SikemuxRadius.row))
                .padding(SikemuxSpace.s3),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s1h)) {
            listOf(0 to "Today", 1 to "Tomorrow", 2 to "In 2 days").forEach { (offset, label) ->
                SikemuxChip(title = label, primary = dayOffset == offset, onClick = { onDay(offset) })
            }
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        ) {
            Text(text = "Time", style = typography.meta, color = palette.tertiary)
            SikemuxChip(title = "-", onClick = { onHour((hour + 23) % 24) })
            Text(
                text = "%02d:%02d".format(hour, minute),
                style = typography.mono(14f),
                color = palette.ink,
            )
            SikemuxChip(title = "+", onClick = { onHour((hour + 1) % 24) })
            SikemuxChip(
                title = if (minute == 0) ":30" else ":00",
                onClick = { onMinute(if (minute == 0) 30 else 0) },
            )
        }
        Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
            Text(
                text = "Returns ${formatClockShort(targetMs)}",
                style = typography.meta,
                color = palette.secondary,
                modifier = Modifier.weight(1f),
            )
            SikemuxChip(title = "Snooze", primary = true, onClick = onConfirm)
        }
    }
}

private fun computeCustomSnoozeMs(
    dayOffset: Int,
    hour: Int,
    minute: Int,
): Long {
    val cal = Calendar.getInstance()
    cal.add(Calendar.DAY_OF_YEAR, dayOffset)
    cal.set(Calendar.HOUR_OF_DAY, hour)
    cal.set(Calendar.MINUTE, minute)
    cal.set(Calendar.SECOND, 0)
    cal.set(Calendar.MILLISECOND, 0)
    val now = System.currentTimeMillis()
    return if (cal.timeInMillis <= now + 60_000L) now + 3_600_000L else cal.timeInMillis
}

package com.nodelike.sikemux.asks

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.Immutable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.CallWork
import com.nodelike.sikemux.core.PersonCall
import com.nodelike.sikemux.core.WorkStage
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxTheme

@Immutable
internal enum class WorkTagTone {
    Accent,
    Live,
    Secondary,
}

@Immutable
internal data class WorkTagSpec(
    val icon: ImageVector,
    val label: String,
    val tone: WorkTagTone,
)

internal object WorkCallRules {
    fun isWorkCall(call: PersonCall): Boolean = call.work is CallWork.Request || call.work is CallWork.Status

    fun isWorkRequest(call: PersonCall): Boolean = call.work is CallWork.Request

    fun senderName(call: PersonCall): String =
        call.fromPerson?.name?.trim()?.takeIf { it.isNotEmpty() } ?: CallWords.askerName(call)

    fun firstName(call: PersonCall): String {
        val name = senderName(call)
        return name.split(Regex("\\s+")).firstOrNull()?.takeIf { it.isNotEmpty() } ?: name
    }

    fun tag(
        call: PersonCall,
        brief: Boolean,
    ): WorkTagSpec? =
        when (val work = call.work) {
            is CallWork.Request ->
                WorkTagSpec(
                    icon = PhoneIcons.Briefcase,
                    label = if (brief) "Request" else "Work request",
                    tone = WorkTagTone.Accent,
                )
            is CallWork.Status -> stageTag(work.stage, brief)
            else -> null
        }

    private fun stageTag(
        stage: WorkStage,
        brief: Boolean,
    ): WorkTagSpec =
        when (stage) {
            WorkStage.ACCEPTED_RESEARCH ->
                WorkTagSpec(PhoneIcons.Flask, if (brief) "Research" else "Accepted · Research", WorkTagTone.Live)
            WorkStage.ACCEPTED_BUILD ->
                WorkTagSpec(PhoneIcons.Wrench, if (brief) "Build" else "Accepted · Build", WorkTagTone.Live)
            WorkStage.DECLINED -> WorkTagSpec(PhoneIcons.Close, "Declined", WorkTagTone.Secondary)
            WorkStage.DONE -> WorkTagSpec(PhoneIcons.CircleCheck, "Done", WorkTagTone.Live)
            WorkStage.UNKNOWN -> WorkTagSpec(PhoneIcons.Briefcase, "Updated", WorkTagTone.Secondary)
        }

    fun stageLine(
        stage: WorkStage,
        who: String,
        task: Long?,
    ): String {
        val name = who.ifBlank { "They" }
        val took =
            when (stage) {
                WorkStage.ACCEPTED_RESEARCH -> "$name took this on as research."
                WorkStage.ACCEPTED_BUILD -> "$name took this on as a build."
                WorkStage.DECLINED -> return "$name passed on this one."
                WorkStage.DONE -> "$name finished this."
                WorkStage.UNKNOWN -> return "$name updated this request."
            }
        if (task == null) return took
        return if (stage == WorkStage.DONE) {
            "$took Task #$task is closed on their board."
        } else {
            "$took It is task #$task on their board."
        }
    }

    fun actionToast(
        call: PersonCall,
        optionId: String?,
    ): String {
        if (!isWorkRequest(call)) return "Marked as seen"
        return when (optionId) {
            "research" -> "Taken as research · @Chief has the task"
            "build" -> "Taken as a build · @Chief has the task"
            else -> {
                val who = firstName(call)
                if (who.isBlank()) "Discarded" else "Discarded · $who will hear"
            }
        }
    }

    fun optionIcon(option: CallOption): ImageVector =
        when (option.id) {
            "research" -> PhoneIcons.Flask
            "build" -> PhoneIcons.Wrench
            else -> PhoneIcons.Close
        }

    fun fileBasename(path: String): String = path.split('/', '\\').lastOrNull { it.isNotEmpty() } ?: path
}

@Composable
internal fun WorkCallTag(
    call: PersonCall,
    brief: Boolean = false,
    modifier: Modifier = Modifier,
) {
    val spec = WorkCallRules.tag(call, brief) ?: return
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val ink =
        when (spec.tone) {
            WorkTagTone.Accent -> palette.accent
            WorkTagTone.Live -> palette.live
            WorkTagTone.Secondary -> palette.secondary
        }
    Row(
        horizontalArrangement = Arrangement.spacedBy(5.dp),
        verticalAlignment = Alignment.CenterVertically,
        modifier =
            modifier
                .height(21.dp)
                .clip(RoundedCornerShape(6.dp))
                .background(ink.copy(alpha = 0.14f))
                .padding(horizontal = 7.dp),
    ) {
        BrandMark(vector = spec.icon, size = 11.dp, tint = ink)
        Text(text = spec.label, style = typography.ui(11.5f, FontWeight.Medium), color = ink, maxLines = 1)
    }
}

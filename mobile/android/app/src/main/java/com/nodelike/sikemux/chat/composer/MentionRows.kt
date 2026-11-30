package com.nodelike.sikemux.chat.composer

import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.NoParams
import com.nodelike.sikemux.core.PhoneCall
import com.nodelike.sikemux.core.PhoneCallable
import com.nodelike.sikemux.core.Skill
import com.nodelike.sikemux.core.SkillsOverview
import com.nodelike.sikemux.design.PhoneIcons
import kotlinx.serialization.KSerializer

sealed interface MentionMark {
    data class Agent(val provider: String) : MentionMark

    data class Icon(val vector: ImageVector) : MentionMark
}

// One thing the menu offers, and what taking it writes into the draft. `plain` titles are words, such as a chat's,
// rather than a handle to type; `group` starts a heading.
data class MentionRow(
    val id: String,
    val title: String,
    val mark: MentionMark,
    val plain: Boolean = false,
    val detail: String? = null,
    val aside: String? = null,
    val group: String? = null,
    val take: () -> Unit,
)

// The rows for a typed word, and what the menu says while it offers none; no words while the list is on its way.
data class MentionRows(
    val rows: List<MentionRow>,
    val empty: String?,
)

internal const val MENTIONS_SHOWN = 8

internal fun skillRows(
    skills: Pair<List<Skill>, String?>?,
    wanted: String,
    write: Write,
): MentionRows {
    val (all, failed) = skills ?: return MentionRows(emptyList(), null)
    if (failed != null) return MentionRows(emptyList(), failed)
    val first = all.filter { it.name.lowercase().startsWith(wanted) }
    val rest =
        all.filter {
            val name = it.name.lowercase()
            !name.startsWith(wanted) && (name.contains(wanted) || it.description.lowercase().contains(wanted))
        }
    val rows =
        (first + rest).take(MENTIONS_SHOWN).map { skill ->
            val id = Mentions.SKILL + skill.name
            MentionRow(id, "\$${skill.name}", MentionMark.Icon(PhoneIcons.Book), detail = skill.description) {
                write("\$${skill.name}", id, null, null)
            }
        }
    return MentionRows(rows, if (rows.isEmpty()) "No skill matches" else null)
}

// The generated call names its answer by its own name, so it reads back as itself rather than the overview.
internal object SkillsCall : PhoneCallable<NoParams, SkillsOverview> {
    override val method: String = PhoneCall.SkillsOverview.method
    override val paramsSerializer: KSerializer<NoParams> = NoParams.serializer()
    override val answerSerializer: KSerializer<SkillsOverview> = SkillsOverview.serializer()
}

internal typealias Write = (String, String?, String?, ChatContext?) -> Unit

internal fun age(millis: Long): String {
    val minutes = (System.currentTimeMillis() - millis) / 60_000
    return when {
        minutes < 1 -> "now"
        minutes < 60 -> "${minutes}m"
        minutes < 60 * 24 -> "${minutes / 60}h"
        minutes < 60 * 24 * 7 -> "${minutes / (60 * 24)}d"
        else -> "${minutes / (60 * 24 * 7)}w"
    }
}

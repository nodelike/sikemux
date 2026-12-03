package com.nodelike.sikemux.chat.composer

import androidx.compose.runtime.Immutable
import androidx.compose.ui.graphics.vector.ImageVector
import com.nodelike.sikemux.core.AgentFace
import com.nodelike.sikemux.core.ChatContext
import com.nodelike.sikemux.core.Skill
import com.nodelike.sikemux.core.TurnState
import com.nodelike.sikemux.design.PhoneIcons

@Immutable
sealed interface MentionMark {
    data class Agent(
        val provider: String,
        val face: AgentFace? = null,
        val chief: Boolean = false,
    ) : MentionMark

    data class Icon(val vector: ImageVector) : MentionMark
}

@Immutable
data class MentionRow(
    val id: String,
    val title: String,
    val mark: MentionMark,
    val plain: Boolean = false,
    val detail: String? = null,
    val aside: String? = null,
    val group: String? = null,
    val turn: TurnState? = null,
    val take: () -> Unit,
)

@Immutable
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

internal typealias Write = (String, String?, String?, ChatContext?) -> Unit

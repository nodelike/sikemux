package com.nodelike.sikemux.chat.composer

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.ChatCommandInfo
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxTheme

object SlashCommands {
    private const val SHOWN = 8
    private const val NAME_CHARACTERS = "_:.-"

    // `/side`, which Sikemux answers itself by opening a side chat, ahead of the agent's own commands.
    val side = ChatCommandInfo(name = "side", description = "Ask aside, with this chat's context")

    // The question after `/side`, empty when none, or null when the text is not `/side`.
    fun side(text: String): String? {
        if (text != "/side" && !text.startsWith("/side ") && !text.startsWith("/side\n")) return null
        return text.drop(side.name.length + 1).trim()
    }

    // The commands with what is typed anywhere in their name, while only a command is typed: Sikemux's own first.
    fun matching(
        commands: List<ChatCommandInfo>,
        typed: String,
    ): List<ChatCommandInfo> {
        if (!typed.startsWith("/") || typed.any { it.isWhitespace() }) return emptyList()
        val needle = typed.drop(1).lowercase()
        val all = listOf(side) + commands.filter { it.name != side.name }
        return all.filter { needle.isEmpty() || it.name.lowercase().contains(needle) }.take(SHOWN)
    }

    // The command a message opens with that the session does not offer. A session that lists none is taken at its
    // word, and a path such as `/usr/bin` goes to the agent as text.
    fun unknownCommand(
        text: String,
        commands: List<ChatCommandInfo>,
    ): String? {
        if (!text.startsWith("/") || commands.isEmpty()) return null
        val word = text.drop(1).takeWhile { !it.isWhitespace() }
        if (word.isEmpty() || !word.all { it.isLetterOrDigit() || it in NAME_CHARACTERS }) return null
        return if (commands.any { it.name == word }) null else word
    }
}

// The commands that match what is typed, over the composer; a tap writes the command into the draft.
@Composable
fun CommandRows(
    matches: List<ChatCommandInfo>,
    onPick: (ChatCommandInfo) -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(modifier.padding(bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        matches.forEach { command -> CommandRow(command) { onPick(command) } }
    }
}

@Composable
private fun CommandRow(
    command: ChatCommandInfo,
    onPick: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.control)
    val interaction = remember { MutableInteractionSource() }
    val pressed by interaction.collectIsPressedAsState()
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 40.dp)
            .alpha(if (pressed) 0.6f else 1f)
            .background(palette.overlay, shape)
            .border(1.dp, palette.border, shape)
            .clickable(interactionSource = interaction, indication = null, role = Role.Button, onClick = onPick)
            .semantics { contentDescription = "/${command.name}, ${command.description}" }
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("/${command.name}", style = SikemuxTheme.typography.mono(13f), color = palette.accent, maxLines = 1)
        Text(
            command.description,
            style = SikemuxTheme.typography.ui(13f),
            color = palette.tertiary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
    }
}

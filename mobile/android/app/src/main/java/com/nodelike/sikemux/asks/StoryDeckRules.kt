package com.nodelike.sikemux.asks

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.CallKind
import com.nodelike.sikemux.core.CallOption
import com.nodelike.sikemux.core.PersonCall

@Immutable
enum class DeckComposerMode {
    WithPick,
    OfferPick,
    PlainNoteOnly,
    HeldQuestion,
    DoOptionBound,
    DoMessageOpen,
    SecretAnswer,
}

@Immutable
data class DeckDecisionRecord(
    val id: String,
    val core: String,
    val call: PersonCall,
    val summary: String,
    val snoozed: Boolean = false,
    val undoable: Boolean = false,
)

object StoryDeckRules {
    const val UNDO_WINDOW_MS = 3_000L
    const val HOLD_CONFIRM_MS = 800L
    const val SWIPE_NEVER_APPROVES = "A swipe never approves this one."
    const val KEEP_HOLDING = "Keep holding to approve."

    private val safeOptionTokens =
        setOf("hold", "cancel", "no", "skip", "decline", "deny", "wait", "notdoing", "not_doing", "reject")

    fun isHighStakes(call: PersonCall): Boolean =
        call.kind == CallKind.MONEY || call.kind == CallKind.ACCESS || call.place != null

    fun canSwipeApprove(call: PersonCall): Boolean =
        !isHighStakes(call) && call.kind != CallKind.DO && call.secret != true

    fun requiresHoldToConfirm(
        call: PersonCall,
        optionId: String?,
    ): Boolean {
        if (!isHighStakes(call)) return false
        if (optionId == null) return true
        val normalizedId = optionId.lowercase().replace("-", "")
        if (normalizedId in safeOptionTokens) return false
        val option = call.options.firstOrNull { it.id == optionId } ?: return true
        val label = option.label.trim().lowercase()
        return !label.startsWith("hold") &&
            !label.startsWith("cancel") &&
            !label.startsWith("don't") &&
            !label.startsWith("do not") &&
            !label.startsWith("wait") &&
            !label.startsWith("decline")
    }

    fun kindLabel(call: PersonCall): String =
        when {
            call.place != null -> "Production"
            call.kind == CallKind.MONEY -> "Money"
            call.kind == CallKind.ACCESS -> "Access"
            call.kind == CallKind.DO -> "Action"
            call.kind == CallKind.LOOK -> "Look"
            else -> "Taste"
        }

    fun shortLabel(option: CallOption): String {
        val raw = option.label.trim()
        return if (raw.length <= 24) raw else "${raw.take(22).trimEnd()}…"
    }

    fun pickOption(call: PersonCall): CallOption? = call.pick?.let { id -> call.options.firstOrNull { it.id == id } }

    fun primaryOption(
        call: PersonCall,
        explicitChoice: List<String>,
    ): CallOption? {
        val chosen = explicitChoice.firstOrNull()?.let { id -> call.options.firstOrNull { it.id == id } }
        return chosen ?: pickOption(call) ?: call.options.firstOrNull()
    }

    fun primaryActionLabel(
        call: PersonCall,
        explicitChoice: List<String>,
    ): String {
        if (call.kind == CallKind.LOOK) return CallWords.SEEN
        val option = primaryOption(call, explicitChoice)
        val short = option?.let(::shortLabel)
        val gated = requiresHoldToConfirm(call, option?.id)
        return when {
            call.kind == CallKind.DO -> short ?: CallWords.DONE
            gated && short != null -> "Hold to approve: $short"
            gated -> "Hold to approve"
            short != null -> "Go with $short"
            else -> CallWords.GO_WITH_THIS
        }
    }

    fun composerMode(
        call: PersonCall,
        explicitChoice: List<String>,
    ): DeckComposerMode =
        when {
            call.secret == true -> DeckComposerMode.SecretAnswer
            isHighStakes(call) -> DeckComposerMode.HeldQuestion
            call.kind == CallKind.DO ->
                if (explicitChoice.isNotEmpty()) DeckComposerMode.DoOptionBound else DeckComposerMode.DoMessageOpen
            explicitChoice.isNotEmpty() -> DeckComposerMode.WithPick
            pickOption(call) != null -> DeckComposerMode.OfferPick
            else -> DeckComposerMode.PlainNoteOnly
        }

    fun composerHint(
        call: PersonCall,
        mode: DeckComposerMode,
    ): String =
        when (mode) {
            DeckComposerMode.SecretAnswer -> CallWords.SECRET_FIELD
            DeckComposerMode.HeldQuestion -> "Ask @${call.asker.name.removePrefix("@")} a question…"
            DeckComposerMode.DoMessageOpen -> "Message @${call.asker.name.removePrefix("@")}…"
            DeckComposerMode.DoOptionBound -> CallWords.ADD_NOTE
            DeckComposerMode.WithPick -> "Add a note for @${call.asker.name.removePrefix("@")}…"
            DeckComposerMode.OfferPick, DeckComposerMode.PlainNoteOnly -> "Write your own answer or note…"
        }

    fun composerFooterNote(
        mode: DeckComposerMode,
        hasText: Boolean,
        hasFiles: Boolean,
    ): String =
        when (mode) {
            DeckComposerMode.SecretAnswer -> "Sent privately"
            DeckComposerMode.HeldQuestion -> "Ask stays held until you approve"
            DeckComposerMode.DoMessageOpen -> "Ask stays open"
            DeckComposerMode.DoOptionBound -> "Closes ask on send"
            DeckComposerMode.WithPick ->
                if (hasText || hasFiles) "Sends your pick and note" else "Sends your pick"
            DeckComposerMode.OfferPick, DeckComposerMode.PlainNoteOnly -> "Note only, approves nothing"
        }

    fun hasWhyContent(call: PersonCall): Boolean =
        !call.context.isNullOrBlank() ||
            !call.against.isNullOrBlank() ||
            !call.action.isNullOrBlank() ||
            call.brief != null ||
            !call.evidence.isNullOrEmpty()
}

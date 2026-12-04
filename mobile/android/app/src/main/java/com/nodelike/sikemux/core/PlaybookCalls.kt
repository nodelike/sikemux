package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.serializer

@Immutable
@Serializable
data class PlaybookCallParams(
    val project: String,
)

@Immutable
@Serializable
data class GraduateRuleCallParams(
    val project: String,
    val candidateId: String,
    val ruleText: String? = null,
)

@Immutable
@Serializable
data class DismissGraduationCallParams(
    val project: String,
    val candidateId: String,
)

@Immutable
@Serializable
data class PlaybookEntryView(
    val id: Long,
    val text: String,
    val knowledge: Boolean = false,
    val pinned: Boolean = false,
    val stale: Boolean = false,
)

@Immutable
@Serializable
data class PlaybookGraduationCandidate(
    val id: String,
    val project: String,
    val kind: CallKind,
    val pattern: String,
    val proposedRule: String,
    val sampleQuestion: String,
    val pickedLabel: String,
    val matches: Long,
    val total: Long,
    val matchPct: Long,
    val overrules: Long,
    val lastAt: Long,
)

@Immutable
@Serializable
data class PlaybookSnapshot(
    val rules: List<PlaybookEntryView> = emptyList(),
    val graduationCandidates: List<PlaybookGraduationCandidate> = emptyList(),
)

object PlaybookCalls {
    object Read : PhoneCallable<PlaybookCallParams, PlaybookSnapshot> {
        override val method: String = "playbook"
        override val paramsSerializer: KSerializer<PlaybookCallParams> = serializer()
        override val answerSerializer: KSerializer<PlaybookSnapshot> = serializer()
    }

    object Graduate : PhoneCallable<GraduateRuleCallParams, PlaybookSnapshot> {
        override val method: String = "graduatePlaybookRule"
        override val paramsSerializer: KSerializer<GraduateRuleCallParams> = serializer()
        override val answerSerializer: KSerializer<PlaybookSnapshot> = serializer()
    }

    object DismissGraduation : PhoneCallable<DismissGraduationCallParams, PlaybookSnapshot> {
        override val method: String = "dismissGraduationCandidate"
        override val paramsSerializer: KSerializer<DismissGraduationCallParams> = serializer()
        override val answerSerializer: KSerializer<PlaybookSnapshot> = serializer()
    }
}

fun isUnsupportedHostCall(error: Throwable): Boolean {
    val detail =
        when (error) {
            is HostCallError.Refused -> error.detail
            is HostCallError.InvalidPayload -> error.detail
            else -> error.message.orEmpty()
        }.lowercase()
    return detail.contains("unknown call") ||
        detail.contains("unknown method") ||
        detail.contains("not found") ||
        detail.contains("unsupported") ||
        detail.contains("does not answer")
}

package com.nodelike.sikemux.artifacts

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageShare

@Immutable
sealed interface ArtifactLife {
    data object Kept : ArtifactLife

    data object WithAsk : ArtifactLife

    data class Goes(val atMs: Long) : ArtifactLife

    companion object {
        fun of(page: ListedPage): ArtifactLife {
            val at = page.at
            return when {
                page.life == "kept" -> Kept
                page.life == "withCall" -> WithAsk
                page.life == "goes" && at != null -> Goes(at)
                page.shared != null -> Kept
                else -> WithAsk
            }
        }
    }
}

@Immutable
data class ArtifactItem(
    val core: String,
    val id: String,
    val title: String,
    val project: String?,
    val agent: String?,
    val shownAtMs: Long,
    val versions: Long,
    val life: ArtifactLife,
    val shared: PageShare?,
    val agentId: String? = null,
) {
    val key: String get() = "$core/$id"

    val section: ArtifactSection
        get() =
            when {
                shared != null -> ArtifactSection.Shared
                life == ArtifactLife.Kept -> ArtifactSection.Kept
                else -> ArtifactSection.Expiring
            }

    companion object {
        fun of(
            core: String,
            page: ListedPage,
        ): ArtifactItem =
            ArtifactItem(
                core = core,
                id = page.id,
                title = page.title,
                project = page.project?.takeIf { it.isNotBlank() },
                agent = page.agent?.takeIf { it.isNotBlank() },
                shownAtMs = page.shownAt,
                versions = page.versions,
                life = ArtifactLife.of(page),
                shared = page.shared,
                agentId = page.agentId?.takeIf { it.isNotBlank() },
            )
    }
}

enum class ArtifactSection(val title: String) {
    Shared("Shared"),
    Expiring("Expiring"),
    Kept("Kept"),
}

@Immutable
data class ArtifactListKey(
    val core: String,
    val project: String?,
    val words: String? = null,
) {
    val diskKey: String get() = "$core:artifacts:list:${project.orEmpty()}"
    val cached: Boolean get() = words.isNullOrBlank()
}

@Immutable
data class ArtifactList(
    val items: List<ArtifactItem> = emptyList(),
    val hasLoaded: Boolean = false,
    val problem: String? = null,
)

@Immutable
sealed interface ArtifactPage {
    data object Loading : ArtifactPage

    data class Ready(
        val html: String,
        val versions: Long,
        val lazyAssets: Boolean = false,
        val desk: String? = null,
    ) : ArtifactPage {
        val htmlKey: Int = 31 * html.hashCode() + if (lazyAssets) 1 else 0
    }

    data class Failed(val problem: String) : ArtifactPage
}

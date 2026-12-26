package com.nodelike.sikemux.artifacts

import androidx.compose.runtime.Immutable
import com.nodelike.sikemux.core.ListedPage
import com.nodelike.sikemux.core.PageShare
import java.util.Objects

@Immutable
sealed interface ArtifactLife {
    data object WithAsk : ArtifactLife

    data class Goes(val atMs: Long) : ArtifactLife

    companion object {
        fun of(page: ListedPage): ArtifactLife {
            val at = page.at
            return when {
                page.life == "withCall" -> WithAsk
                page.life == "goes" && at != null -> Goes(at)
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
    val version: Long = 0L,
    val versions: Long,
    val latestId: String? = null,
    val pinned: Boolean = false,
    val life: ArtifactLife,
    val shared: PageShare?,
    val agentId: String? = null,
) {
    val key: String get() = "$core/$id"

    val section: ArtifactSection
        get() =
            when {
                pinned -> ArtifactSection.Pinned
                shared != null -> ArtifactSection.Shared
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
                version = page.version ?: 0L,
                versions = page.versions,
                latestId = page.latestId?.takeIf { it.isNotBlank() },
                pinned = page.pinned == true,
                life = ArtifactLife.of(page),
                shared = page.shared,
                agentId = page.agentId?.takeIf { it.isNotBlank() },
            )
    }
}

enum class ArtifactSection(val title: String) {
    Pinned("Pinned"),
    Shared("Shared"),
    Expiring("Expiring"),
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
        val shownAt: Long,
        val lazyAssets: Boolean = false,
        val desk: String? = null,
    ) : ArtifactPage {
        val htmlKey: Int = Objects.hash(html, shownAt, lazyAssets)
    }

    data class Failed(val problem: String) : ArtifactPage
}

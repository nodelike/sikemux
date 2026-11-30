package com.nodelike.sikemux.stash

import androidx.compose.runtime.Immutable
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class StashKind {
    @SerialName("link")
    LINK,

    @SerialName("text")
    TEXT,

    @SerialName("image")
    IMAGE,

    @SerialName("video")
    VIDEO,

    @SerialName("file")
    FILE,

    @SerialName("prompt")
    PROMPT,
    ;

    val carriesFile: Boolean get() = this == IMAGE || this == VIDEO || this == FILE
}

@Immutable
@Serializable
data class StashPreview(
    val title: String? = null,
    val site: String? = null,
    val description: String? = null,
    val imageUrl: String? = null,
    val iconUrl: String? = null,
)

/** Where a stashed item should go: a host, and a chat or project on it. */
@Immutable
@Serializable
data class StashTarget(
    val hostKey: String,
    val chatId: String? = null,
    val projectPath: String? = null,
    val newChat: Boolean? = null,
)

@Immutable
@Serializable
data class StashItem(
    val id: String,
    val kind: StashKind,
    val url: String? = null,
    val text: String? = null,
    val attachments: List<StashItem>? = null,
    val note: String? = null,
    val name: String? = null,
    val mime: String? = null,
    val size: Long? = null,
    val preview: StashPreview? = null,
    val target: StashTarget? = null,
    val createdAt: String,
    val takenAt: String? = null,
    val fromDevice: String? = null,
)

@Serializable
data class StashList(
    val items: List<StashItem>,
    val seenAt: String? = null,
    val cursor: String? = null,
)

@Serializable
data class StashAdd(
    val kind: StashKind,
    val url: String? = null,
    val text: String? = null,
    val note: String? = null,
    val target: StashTarget? = null,
)

@Serializable
internal data class StashTaken(val taken: Boolean)

@Serializable
internal data class StashSeen(val at: String)

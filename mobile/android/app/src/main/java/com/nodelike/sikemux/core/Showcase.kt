package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import uniffi.sikemux_mobile.ChatAttachment
import uniffi.sikemux_mobile.ChatMark
import uniffi.sikemux_mobile.ConnectionInterface
import uniffi.sikemux_mobile.CoreEvent
import uniffi.sikemux_mobile.CoreListener
import uniffi.sikemux_mobile.MobileException
import java.io.File
import java.util.Base64
import java.util.concurrent.atomic.AtomicBoolean

@Immutable
data class ShowcaseWorld(
    val paired: List<PairedDevice>,
    val viewsByCore: Map<String, String>,
    val hostJsonByCore: Map<String, String>,
    val calls: Map<String, String> = emptyMap(),
    val chats: Map<String, String> = emptyMap(),
    val toolDetails: Map<String, Map<String, String>> = emptyMap(),
    val files: Map<String, String> = emptyMap(),
    /** Hosts that can't be reached and only have the view they last sent. */
    val offline: Set<String> = emptySet(),
) {
    fun viewFor(core: String): String = viewsByCore[core] ?: viewsByCore.values.firstOrNull() ?: EMPTY_VIEW_JSON

    fun hostFor(core: String): String = hostJsonByCore[core] ?: hostJsonByCore.values.firstOrNull() ?: DEFAULT_HOST_JSON

    /** What an offline host is still drawn from, as a real one is from its kept view. */
    suspend fun lastViewOf(
        core: String,
        decodeOn: CoroutineDispatcher,
    ): DeviceView? {
        if (core !in offline) return null
        return withContext(decodeOn) { WireJson.decodeFromString<DeviceView>(viewFor(core)) }
    }

    companion object {
        const val SHOWCASE_EXTRA_PATH = "sikemux_showcase_path"
        const val SHOWCASE_EXTRA_OPEN = "sikemux_showcase_open"
        const val SHOWCASE_EXTRA_DEMO = "sikemux_showcase_demo"

        fun fromFile(file: File): ShowcaseWorld? {
            if (!file.exists()) return null
            val raw = runCatching { file.readText(Charsets.UTF_8) }.getOrNull() ?: return null
            return fromJson(raw)
        }

        fun fromJson(raw: String): ShowcaseWorld? {
            val root = runCatching { WireJson.parseToJsonElement(raw).jsonObject }.getOrNull() ?: return null
            val pairedElement = root["paired"] ?: return null
            val paired =
                runCatching { WireJson.decodeFromJsonElement(PairedListSerializer, pairedElement) }.getOrNull()
                    ?: return null
            val defaultCore = paired.firstOrNull()?.core ?: STUDIO_CORE
            val viewJson = root["view"]?.toString() ?: EMPTY_VIEW_JSON
            val hostJson = root["host"]?.toString() ?: DEFAULT_HOST_JSON
            val calls = stringMap(root["calls"] as? JsonObject)
            val chats = stringMap(root["chats"] as? JsonObject)
            val detailsObj = root["details"] as? JsonObject
            val details =
                detailsObj?.mapValues { (_, value) -> stringMap(value as? JsonObject) } ?: emptyMap()
            return ShowcaseWorld(
                paired = paired,
                viewsByCore = mapOf(defaultCore to viewJson),
                hostJsonByCore = mapOf(defaultCore to hostJson),
                calls = calls,
                chats = chats,
                toolDetails = details,
                files = filesIn(root),
            )
        }

        fun defaultMultiHost(): ShowcaseWorld {
            val paired =
                listOf(
                    PairedDevice(
                        core = STUDIO_CORE,
                        access = DeviceAccess.FULL,
                        pairedAt = 1_760_000_000_000L,
                        name = "Studio MacBook Pro",
                        model = "MacBook Pro",
                        channel = BuildChannel.NIGHTLY,
                        version = "0.2.1-nightly.14",
                    ),
                    PairedDevice(
                        core = MINI_CORE,
                        access = DeviceAccess.FULL,
                        pairedAt = 1_760_000_050_000L,
                        name = "Build Mac mini",
                        model = "Mac mini",
                        channel = BuildChannel.STABLE,
                        version = "0.2.1",
                    ),
                )
            return ShowcaseWorld(
                paired = paired,
                viewsByCore = mapOf(STUDIO_CORE to EMPTY_VIEW_JSON, MINI_CORE to EMPTY_VIEW_JSON),
                hostJsonByCore =
                    mapOf(
                        STUDIO_CORE to DEFAULT_HOST_JSON,
                        MINI_CORE to MINI_HOST_JSON,
                    ),
                calls = mapOf("agentCatalog" to "[]", "pages" to "[]"),
            )
        }

        /** The pictures a showcase chat's messages carry, in base64 by their path on the pretend host. */
        fun filesIn(showcase: JsonObject): Map<String, String> =
            (showcase["files"] as? JsonObject)?.mapValues { (_, data) -> data.jsonPrimitive.content }.orEmpty()

        private val PairedListSerializer =
            kotlinx.serialization.builtins.ListSerializer(PairedDevice.serializer())

        private fun stringMap(obj: JsonObject?): Map<String, String> =
            obj?.mapValues { (_, v) -> v.toString() } ?: emptyMap()

        const val STUDIO_CORE = "1111111111111111111111111111111111111111111111111111111111111111"
        const val MINI_CORE = "2222222222222222222222222222222222222222222222222222222222222222"

        private const val DEFAULT_HOST_JSON =
            """{"name":"Studio MacBook Pro","model":"MacBook Pro","version":"0.2.1-nightly.14",""" +
                """"channel":"nightly","home":"/Users/demo","access":"full"}"""

        private const val MINI_HOST_JSON =
            """{"name":"Build Mac mini","model":"Mac mini","version":"0.2.1",""" +
                """"channel":"stable","home":"/Users/demo","access":"full"}"""

        private const val EMPTY_VIEW_JSON =
            """{"workspace":{"projects":[],"launchers":[],"palette":{},"backdrop":{"texture":true}},""" +
                """"sessions":[],"chats":[],"attentions":[],""" +
                """"recent":[],"inbox":{"items":[],"working":0,"away":false,"agentMessages":{},""" +
                """"remoteAgents":[],"agents":[],"projects":{},"needs":{}},""" +
                """"layout":{},"faceStyle":{"on":true,"pack":"glow","shape":"mixed","motion":true}}"""
    }
}

@Suppress("TooManyFunctions")
class ShowcaseConnection(
    private val world: ShowcaseWorld,
    private val core: String,
    listener: CoreListener,
    scope: CoroutineScope,
    dispatcher: CoroutineDispatcher = Dispatchers.Default,
) : ConnectionInterface {
    private val open = AtomicBoolean(true)

    init {
        val viewJson = world.viewFor(core)
        scope.launch(dispatcher) {
            runCatching { listener.events(listOf(CoreEvent.View(viewJson = viewJson))) }
        }
    }

    override suspend fun call(
        method: String,
        paramsJson: String,
    ): String {
        if (method == PhoneCall.ChatToolDetail.method) {
            val params = runCatching { WireJson.parseToJsonElement(paramsJson).jsonObject }.getOrNull()
            val agentId = params?.get("agentId")?.jsonPrimitive?.contentOrNull.orEmpty()
            val toolCallId = params?.get("toolCallId")?.jsonPrimitive?.contentOrNull.orEmpty()
            return world.toolDetails[agentId]?.get(toolCallId) ?: "{}"
        }
        if (method == PhoneCall.BrowserStreamNext.method) delay(1_000L)
        return world.calls[method] ?: throw unknown(method)
    }

    override suspend fun attachChat(
        agentId: String,
        since: ChatMark?,
    ): ChatAttachment {
        val chatJson = world.chats[agentId] ?: return ChatAttachment.Missing
        return ChatAttachment.Live(viewJson = chatJson, mark = ChatMark(feed = agentId, seq = 0uL))
    }

    override suspend fun host(): String = world.hostFor(core)

    override fun isOpen(): Boolean = open.get()

    override fun disconnect() {
        open.set(false)
    }

    override suspend fun answerPermission(
        agentId: String,
        requestId: String,
        optionId: String?,
    ) = Unit

    override suspend fun attachFile(
        agentId: String,
        name: String,
        mime: String,
        bytes: ByteArray,
    ): String = "/Users/demo/Library/Caches/com.nodelike.sikemux/pasted/$name"

    override suspend fun callToFile(
        method: String,
        paramsJson: String,
        field: String,
        path: String,
    ): String {
        val params = runCatching { WireJson.parseToJsonElement(paramsJson).jsonObject }.getOrNull()
        val data = world.files[params?.get("path")?.jsonPrimitive?.contentOrNull] ?: throw unknown(method)
        File(path).writeBytes(Base64.getDecoder().decode(data))
        return "{}"
    }

    override suspend fun cancel(agentId: String) = Unit

    override suspend fun chatHistory(
        agentId: String,
        feed: String,
        before: ULong,
        turns: UInt,
    ): String = throw unknown("chat history")

    override suspend fun clearNotifications() = Unit

    override suspend fun detachChat(agentId: String) = Unit

    override suspend fun prompt(
        agentId: String,
        messageId: String?,
        text: String,
        paths: List<String>,
    ) = Unit

    override suspend fun resumeChat(recent: String): String = throw unknown("a recent chat")

    override suspend fun saveBackdrop(
        dir: String,
        id: String,
    ): String? = null

    override suspend fun setChatConfig(
        agentId: String,
        configId: String,
        value: String,
    ): String = value

    override suspend fun setForeground(foreground: Boolean) = Unit

    override suspend fun setNotifications(
        keyId: UInt,
        key: ByteArray,
        prefsJson: String,
    ) = Unit

    override suspend fun setPermissionMode(
        agentId: String,
        mode: String,
    ) = Unit

    override suspend fun startChat(
        launcher: String,
        project: String,
        permissionMode: String?,
    ): String = throw unknown("a new chat")

    override suspend fun steer(
        agentId: String,
        text: String,
        paths: List<String>,
    ): Boolean = true

    override suspend fun stopChat(agentId: String) = Unit

    override suspend fun stopTask(
        agentId: String,
        taskId: String,
    ) = Unit

    override suspend fun unpair() = Unit

    override suspend fun wakeChat(agentId: String) = Unit

    private fun unknown(what: String): MobileException =
        MobileException.Refused(detail = "The showcase host does not answer $what.", kind = null)
}

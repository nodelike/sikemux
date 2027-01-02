package com.nodelike.sikemux.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.core.WireJson
import com.nodelike.sikemux.dictate.DictateStage
import com.nodelike.sikemux.home.HomeTab
import com.nodelike.sikemux.voice.DictationTarget
import com.nodelike.sikemux.voice.PendingDictationDraft
import com.nodelike.sikemux.voice.VoiceUiState
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import java.io.File

internal data class ShowcaseLaunch(
    val world: ShowcaseWorld,
    val servers: ShowcaseServers,
    val initialRoute: Route,
    val initialTab: HomeTab = HomeTab.Agents,
    val openSettings: Boolean = false,
    val openUrl: Uri? = null,
    val voice: VoiceUiState? = null,
    val dictate: DictateStage? = null,
    val draft: PendingDictationDraft? = null,
    val palette: Map<String, String>? = null,
    val homeHost: String? = null,
)

internal object ShowcaseHarness {
    const val EXTRA_SHOWCASE = "showcase"
    const val EXTRA_SCENE = "showcase_scene"
    const val EXTRA_LIGHT = "showcase_light"
    const val EXTRA_SERVERS = "sikemux_showcase_servers"

    const val CHAT_CHIEF = "showcase-chief"
    const val CHAT_ADAPTER_HUNT = "showcase-adapter-hunt"
    const val CHAT_PAGE_SHOWN = "showcase-page-shown"
    const val CHAT_QUIET_STRETCH = "showcase-quiet-stretch"
    const val CHAT_LOGIN_FIX = "showcase-login-fix"
    const val CHAT_SIGNUP_CHECK = "showcase-signup-check"
    const val CHAT_ASK_ANSWERED = "showcase-ask-answered"
    const val CHAT_PAID = "showcase-paid"
    const val CHAT_BETWEEN_STEPS = "showcase-between-steps"
    const val CALL_DB_MIGRATION = "showcase-call-1"
    const val CALL_PROD_SECRET = "showcase-call-2"
    const val PAGE_PERF_REPORT = "showcase-page-1"
    const val PAGE_DIFF_AUDIT = "showcase-page-2"

    private const val RUNNING_FOR_MS = 41_000L
    private val RUNNING = Regex(""""running": ?true""")
    private val SENT_TIME = Regex(""""sentAt": ?(\d{13})""")
    private val RECORDED_TIME = Regex("""("(?:at|sentAt|startedAt|endedAt)": ?)(\d{13})""")

    fun parseIntent(
        context: Context,
        intent: Intent?,
    ): ShowcaseLaunch? {
        if (!BuildConfig.DEBUG && !BuildConfig.IS_DEV) return null
        if (intent == null) return null
        val path = intent.getStringExtra(ShowcaseWorld.SHOWCASE_EXTRA_PATH)?.takeIf { it.isNotBlank() }
        val demo =
            intent.getBooleanExtra(EXTRA_SHOWCASE, false) ||
                intent.getBooleanExtra(ShowcaseWorld.SHOWCASE_EXTRA_DEMO, false)
        val scene = intent.getStringExtra(EXTRA_SCENE)?.trim()?.lowercase()
        val openRaw = intent.getStringExtra(ShowcaseWorld.SHOWCASE_EXTRA_OPEN)?.takeIf { it.isNotBlank() }
        val serversPath = intent.getStringExtra(EXTRA_SERVERS)?.takeIf { it.isNotBlank() }
        if (!demo && listOfNotNull(path, scene, serversPath).isEmpty()) return null

        val main = path?.let { ShowcaseWorld.fromFile(File(it)) } ?: buildBundledWorld(context)
        val file = serversPath?.let(ShowcaseServerFile::read) ?: ShowcaseServerFile.cloudOnly
        val world = file.addTo(main)
        val openUrl = openRaw?.let(Uri::parse)
        val core = world.paired.firstOrNull()?.core ?: ShowcaseWorld.STUDIO_CORE
        val (route, tab, settings) = resolveScene(core, scene)
        val composer = openUrl?.let { composerOf(core, it) } ?: composerOf(route)
        val voice = ShowcaseVoice.scene(scene, composer)
        val servers = ShowcaseServers(file, main.paired)
        val palette = ShowcasePalette.LIGHT.takeIf { intent.getBooleanExtra(EXTRA_LIGHT, false) }
        val painted = palette?.let { ShowcasePalette.paint(world, it) } ?: world
        val dictate = ShowcaseDictate.scene(scene)
        val draft = ShowcaseDictate.draft(scene)
        val homeHost = ShowcaseDictate.target.core.takeIf { palette != null }
        return ShowcaseLaunch(painted, servers, route, tab, settings, openUrl, voice, dictate, draft, palette, homeHost)
    }

    private fun composerOf(
        core: String,
        link: Uri,
    ): DictationTarget? {
        val (page, id) = link.pathSegments.takeLast(2).takeIf { it.size == 2 } ?: return null
        return when {
            page == "chat" -> DictationTarget.chat(core, id)
            page == "artifact" -> DictationTarget.artifact(core, "$core/$id", agentId = null)
            page == "call" -> DictationTarget.ask(core, id, agentId = null)
            id == "new" -> DictationTarget.newChat(core, project = null)
            else -> null
        }
    }

    private fun composerOf(route: Route): DictationTarget? =
        when (route) {
            is Route.Chat -> DictationTarget.chat(route.core, route.agentId)
            is Route.NewChat -> route.core?.let { DictationTarget.newChat(it, route.projectId) }
            is Route.Artifact -> DictationTarget.artifact(route.core, "${route.core}/${route.pageId}", agentId = null)
            is Route.Call -> DictationTarget.ask(route.core, route.callId, agentId = null)
            else -> null
        }

    private fun resolveScene(
        core: String,
        scene: String?,
    ): Triple<Route, HomeTab, Boolean> =
        when (scene) {
            "chat" -> Triple(Route.Chat(core = core, agentId = CHAT_ADAPTER_HUNT), HomeTab.Agents, false)
            "quiet_stretch" -> Triple(Route.Chat(core = core, agentId = CHAT_QUIET_STRETCH), HomeTab.Agents, false)
            "settled_turn" -> Triple(Route.Chat(core = core, agentId = CHAT_LOGIN_FIX), HomeTab.Agents, false)
            "paid_chat" -> Triple(Route.Chat(core = core, agentId = CHAT_PAID), HomeTab.Agents, false)
            "between_steps" -> Triple(Route.Chat(core = core, agentId = CHAT_BETWEEN_STEPS), HomeTab.Agents, false)
            "live_turn" -> Triple(Route.Chat(core = core, agentId = CHAT_SIGNUP_CHECK), HomeTab.Agents, false)
            "dictation", "voice_call", "voice_call_minimized" ->
                Triple(Route.Chat(core = core, agentId = CHAT_LOGIN_FIX), HomeTab.Agents, false)
            "answered_ask" -> Triple(Route.Chat(core = core, agentId = CHAT_ASK_ANSWERED), HomeTab.Agents, false)
            "call", "ask", "ask_dictation" ->
                Triple(
                    Route.Call(core = core, callId = CALL_DB_MIGRATION),
                    HomeTab.Asks,
                    false,
                )
            "secret_call" -> Triple(Route.Call(core = core, callId = CALL_PROD_SECRET), HomeTab.Asks, false)
            "artifact", "page", "artifact_dictation" ->
                Triple(
                    Route.Artifact(core = core, pageId = PAGE_PERF_REPORT, title = "Startup latency report"),
                    HomeTab.Artifacts,
                    false,
                )
            "new_chat", "new-chat", "new_chat_dictation" ->
                Triple(Route.NewChat(core = core, projectId = "proj-sikemux"), HomeTab.Agents, false)
            "settings", "account" -> Triple(Route.Home, HomeTab.Agents, true)
            "asks" -> Triple(Route.Home, HomeTab.Asks, false)
            "artifacts" -> Triple(Route.Home, HomeTab.Artifacts, false)
            else -> Triple(Route.Home, HomeTab.Agents, false)
        }

    private val sceneAssets =
        mapOf(
            CHAT_QUIET_STRETCH to "showcase/quiet-stretch.json",
            CHAT_LOGIN_FIX to "showcase/login-fix.json",
            CHAT_SIGNUP_CHECK to "showcase/signup-check.json",
            CHAT_ASK_ANSWERED to "showcase/ask-answered.json",
        )

    private fun buildBundledWorld(context: Context): ShowcaseWorld {
        val adapterChat = readAsset(context, "showcase/adapter-hunt.json") ?: ShowcaseFixtures.fallbackChatJson()
        val pageChat = readAsset(context, "showcase/page-shown.json") ?: ShowcaseFixtures.fallbackChatJson()
        val sceneChats =
            sceneAssets.mapNotNull { (chat, asset) -> readAsset(context, asset)?.let { chat to it } }.toMap()
        val paidChat = sceneChats[CHAT_LOGIN_FIX]?.let { mapOf(CHAT_PAID to ShowcaseProviders.withSavedModels(it)) }
        val betweenSteps =
            sceneChats[CHAT_SIGNUP_CHECK]?.let { mapOf(CHAT_BETWEEN_STEPS to ShowcaseProviders.betweenSteps(it)) }
        val madeChats = paidChat.orEmpty() + betweenSteps.orEmpty()
        return buildWorld(adapterChat, pageChat, System.currentTimeMillis(), sceneChats + madeChats)
    }

    internal fun buildWorld(
        adapterChat: String = ShowcaseFixtures.fallbackChatJson(),
        pageChat: String = ShowcaseFixtures.fallbackChatJson(),
        now: Long = System.currentTimeMillis(),
        sceneChats: Map<String, String> = emptyMap(),
    ): ShowcaseWorld {
        val base = ShowcaseWorld.defaultMultiHost()
        val recorded =
            mapOf(CHAT_CHIEF to adapterChat, CHAT_ADAPTER_HUNT to adapterChat, CHAT_PAGE_SHOWN to pageChat) +
                sceneChats
        val chats = recorded.mapValues { (_, chat) -> runningNow(chat, now) }
        return base.copy(
            viewsByCore =
                mapOf(
                    ShowcaseWorld.STUDIO_CORE to ShowcaseFixtures.studioViewJson(now),
                    ShowcaseWorld.MINI_CORE to ShowcaseFixtures.miniViewJson(now),
                ),
            chats = chats,
            toolDetails = chats.mapValues { (_, chat) -> recordedToolDetails(chat) },
            files = chats.values.fold(emptyMap()) { files, chat -> files + recordedFiles(chat) },
            calls =
                mapOf(
                    "agentCatalog" to ShowcaseFixtures.CATALOG_JSON,
                    "modelRoutes" to ShowcaseProviders.ROUTES,
                    "attentionState" to ShowcaseProviders.ATTENTION,
                    "playbook" to ShowcaseProviders.playbookJson(now),
                    "pages" to ShowcaseFixtures.pagesJson(now),
                    "page" to ShowcaseFixtures.pageHtmlJson(now),
                    "pageVersions" to ShowcaseFixtures.pageVersionsJson(now),
                    "answerCall" to "null",
                    "askSnoozePresets" to ShowcaseFixtures.snoozePresetsJson(now),
                    "pinPage" to "null",
                    "steerQueued" to "null",
                    "snoozeCall" to "null",
                    "snoozePresets" to ShowcaseFixtures.snoozePresetsJson(now),
                ),
        )
    }

    // A running turn's clock counts from now, so a recorded one has all its times moved along by the same amount.
    private fun runningNow(
        chatJson: String,
        now: Long,
    ): String {
        if (!RUNNING.containsMatchIn(chatJson)) return chatJson
        val asked = SENT_TIME.find(chatJson)?.groupValues?.get(1)?.toLong() ?: return chatJson
        val moved = now - RUNNING_FOR_MS - asked
        return RECORDED_TIME.replace(chatJson) { "${it.groupValues[1]}${it.groupValues[2].toLong() + moved}" }
    }

    // A recorded chat carries what each of its tool calls answers when opened, by tool call id.
    private fun recordedToolDetails(chatJson: String): Map<String, String> {
        val details = runCatching { WireJson.parseToJsonElement(chatJson).jsonObject["details"] }.getOrNull()
        return (details as? JsonObject)?.mapValues { (_, detail) -> detail.toString() }.orEmpty()
    }

    private fun recordedFiles(chatJson: String): Map<String, String> =
        runCatching { ShowcaseWorld.filesIn(WireJson.parseToJsonElement(chatJson).jsonObject) }.getOrDefault(emptyMap())

    private fun readAsset(
        context: Context,
        path: String,
    ): String? = runCatching { context.assets.open(path).bufferedReader().use { it.readText() } }.getOrNull()
}

package com.nodelike.sikemux.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.home.HomeTab
import java.io.File

internal data class ShowcaseLaunch(
    val world: ShowcaseWorld,
    val initialRoute: Route,
    val initialTab: HomeTab = HomeTab.Agents,
    val openSettings: Boolean = false,
    val openUrl: Uri? = null,
)

internal object ShowcaseHarness {
    const val EXTRA_SHOWCASE = "showcase"
    const val EXTRA_SCENE = "showcase_scene"

    const val CHAT_ADAPTER_HUNT = "showcase-adapter-hunt"
    const val CHAT_PAGE_SHOWN = "showcase-page-shown"
    const val CALL_DB_MIGRATION = "showcase-call-1"
    const val PAGE_PERF_REPORT = "showcase-page-1"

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
        if (!demo && path == null && scene == null) return null

        val world = path?.let { ShowcaseWorld.fromFile(File(it)) } ?: buildBundledWorld(context)
        val openUrl = openRaw?.let(Uri::parse)
        val core = world.paired.firstOrNull()?.core ?: ShowcaseWorld.STUDIO_CORE
        val (route, tab, settings) = resolveScene(core, scene)
        return ShowcaseLaunch(world, route, tab, settings, openUrl)
    }

    private fun resolveScene(
        core: String,
        scene: String?,
    ): Triple<Route, HomeTab, Boolean> =
        when (scene) {
            "chat" -> Triple(Route.Chat(core = core, agentId = CHAT_ADAPTER_HUNT), HomeTab.Agents, false)
            "call", "ask" -> Triple(Route.Call(core = core, callId = CALL_DB_MIGRATION), HomeTab.Asks, false)
            "artifact", "page" ->
                Triple(
                    Route.Artifact(core = core, pageId = PAGE_PERF_REPORT, title = "Startup latency report"),
                    HomeTab.Artifacts,
                    false,
                )
            "new_chat", "new-chat" ->
                Triple(Route.NewChat(core = core, projectId = "proj-sikemux"), HomeTab.Agents, false)
            "settings", "account" -> Triple(Route.Home, HomeTab.Agents, true)
            "terminals" -> Triple(Route.Home, HomeTab.Terminals, false)
            "asks" -> Triple(Route.Home, HomeTab.Asks, false)
            "artifacts" -> Triple(Route.Home, HomeTab.Artifacts, false)
            else -> Triple(Route.Home, HomeTab.Agents, false)
        }

    private fun buildBundledWorld(context: Context): ShowcaseWorld {
        val base = ShowcaseWorld.defaultMultiHost()
        val now = System.currentTimeMillis()
        val adapterChat = readAsset(context, "showcase/adapter-hunt.json") ?: fallbackChatJson()
        val pageChat = readAsset(context, "showcase/page-shown.json") ?: fallbackChatJson()
        return base.copy(
            viewsByCore =
                mapOf(
                    ShowcaseWorld.STUDIO_CORE to studioViewJson(now),
                    ShowcaseWorld.MINI_CORE to miniViewJson(),
                ),
            chats = mapOf(CHAT_ADAPTER_HUNT to adapterChat, CHAT_PAGE_SHOWN to pageChat),
            calls =
                mapOf(
                    "agentCatalog" to CATALOG_JSON,
                    "pages" to pagesJson(now),
                    "page" to pageHtmlJson(now),
                    "answerCall" to "{}",
                    "snoozePresets" to snoozePresetsJson(now),
                ),
        )
    }

    private fun readAsset(
        context: Context,
        path: String,
    ): String? = runCatching { context.assets.open(path).bufferedReader().use { it.readText() } }.getOrNull()

    private fun studioViewJson(now: Long): String =
        """
        {
          "workspace": ${studioWorkspaceJson()},
          "sessions": ${studioSessionsJson(now)},
          "chats": ${studioChatsJson(now)},
          "attentions": [],
          "recent": [],
          "calls": ${studioCallsJson(now)},
          "inbox": ${studioInboxJson(now)},
          "layout": {},
          "faceStyle": {"on": true, "pack": "all", "shape": "mixed", "motion": true}
        }
        """.trimIndent()

    private fun studioWorkspaceJson(): String =
        """
        {
          "projects": [
            {
              "id": "proj-sikemux",
              "name": "sikemux",
              "path": "/Users/demo/proj/sikemux",
              "active": true,
              "git": {"branch": "main", "dirty": true}
            }
          ],
          "launchers": [
            {
              "id": "claude",
              "label": "Claude",
              "provider": "claude",
              "permissionMode": "workspace-write",
              "configOptions": []
            },
            {
              "id": "codex",
              "label": "Codex",
              "provider": "codex",
              "permissionMode": "workspace-write",
              "configOptions": []
            }
          ],
          "palette": {},
          "backdrop": {"texture": true}
        }
        """.trimIndent()

    private fun studioSessionsJson(now: Long): String =
        """
        [
          {
            "id": "term-1",
            "title": "cargo test",
            "cwd": "/Users/demo/proj/sikemux",
            "project": "proj-sikemux",
            "running": true,
            "alive": true,
            "command": "cargo test -p sikemux-wire",
            "startedAt": ${now - 180_000}
          },
          {
            "id": "term-2",
            "title": "pnpm dev",
            "cwd": "/Users/demo/proj/sikemux/docs-site",
            "project": "proj-sikemux",
            "running": true,
            "alive": true,
            "command": "pnpm dev",
            "startedAt": ${now - 640_000}
          }
        ]
        """.trimIndent()

    private fun studioChatsJson(now: Long): String =
        """
        [
          {
            "agentId": "$CHAT_ADAPTER_HUNT",
            "title": "Find the adapter leak",
            "provider": "claude",
            "name": "Otter",
            "project": "proj-sikemux",
            "activeAt": ${now - 120_000}
          },
          {
            "agentId": "$CHAT_PAGE_SHOWN",
            "title": "Startup latency report",
            "provider": "codex",
            "name": "Lynx",
            "project": "proj-sikemux",
            "activeAt": ${now - 420_000}
          }
        ]
        """.trimIndent()

    private fun studioCallsJson(now: Long): String =
        """
        [
          {
            "id": "$CALL_DB_MIGRATION",
            "headline": "Run staging migration now?",
            "question": "The new index migration takes about 40 seconds. Should I apply it on staging now?",
            "state": "open",
            "raisedAt": ${now - 240_000},
            "project": "/Users/demo/proj/sikemux",
            "asker": {"agentId": "$CHAT_ADAPTER_HUNT", "name": "Otter", "cli": "claude"},
            "options": [
              {"id": "yes", "label": "Apply on staging", "detail": "Runs migration and verifies row counts"},
              {"id": "wait", "label": "Wait for review", "detail": "Leaves staging untouched"}
            ]
          }
        ]
        """.trimIndent()

    private fun studioInboxJson(now: Long): String =
        """
        {
          "items": [],
          "working": 1,
          "away": false,
          "agentMessages": {},
          "remoteAgents": [],
          "agents": [
            {
              "agentId": "$CHAT_ADAPTER_HUNT",
              "title": "Find the adapter leak",
              "name": "Otter",
              "cli": "claude",
              "project": "proj-sikemux",
              "group": "blocked",
              "activeAt": ${now - 120_000},
              "titled": true,
              "turn": {"state": "needsYou", "since": ${now - 240_000}}
            },
            {
              "agentId": "$CHAT_PAGE_SHOWN",
              "title": "Startup latency report",
              "name": "Lynx",
              "cli": "codex",
              "project": "proj-sikemux",
              "group": "working",
              "activeAt": ${now - 60_000},
              "titled": true,
              "turn": {"state": "working", "since": ${now - 60_000}, "doing": "Measuring cold start"}
            }
          ],
          "projects": {},
          "needs": {}
        }
        """.trimIndent()

    private fun miniViewJson(): String =
        """
        {
          "workspace": {
            "projects": [
              {"id": "proj-front", "name": "sikemux-front", "path": "/Users/demo/proj/sikemux-front", "active": true}
            ],
            "launchers": [
              {
                "id": "claude",
                "label": "Claude",
                "provider": "claude",
                "permissionMode": "workspace-write",
                "configOptions": []
              }
            ],
            "palette": {},
            "backdrop": {"texture": true}
          },
          "sessions": [],
          "chats": [],
          "attentions": [],
          "recent": [],
          "calls": [],
          "inbox": {
            "items": [],
            "working": 0,
            "away": false,
            "agentMessages": {},
            "remoteAgents": [],
            "agents": [],
            "projects": {},
            "needs": {}
          },
          "layout": {},
          "faceStyle": {"on": true, "pack": "all", "shape": "mixed", "motion": true}
        }
        """.trimIndent()

    private fun pagesJson(now: Long): String =
        """
        [
          {
            "id": "$PAGE_PERF_REPORT",
            "title": "Startup latency report",
            "project": "sikemux",
            "agent": "Lynx",
            "shownAt": ${now - 360_000},
            "versions": 2,
            "life": "kept"
          }
        ]
        """.trimIndent()

    private fun pageHtmlJson(now: Long): String {
        val html =
            listOf(
                "<!doctype html><html><head><meta charset='utf-8'>",
                "<meta name='viewport' content='width=device-width,initial-scale=1'>",
                "<style>body{background:#09090B;color:#EDEDEF;font-family:system-ui,sans-serif;padding:20px;",
                "line-height:1.5}h1{font-size:20px;margin:0 0 12px}table{width:100%;border-collapse:collapse;",
                "margin-top:16px}td,th{text-align:left;padding:10px 8px;border-bottom:1px solid #222228;",
                "font-size:14px}.num{font-variant-numeric:tabular-nums;color:#5CB373}</style></head><body>",
                "<h1>Startup latency report</h1><p>Measured cold-start times on arm64-v8a after trimming ",
                "native exports and preloading Aura Noir tokens.</p><table><tr><th>Stage</th><th>Duration</th></tr>",
                "<tr><td>Application.onCreate</td><td class='num'>38 ms</td></tr>",
                "<tr><td>First Compose frame</td><td class='num'>142 ms</td></tr>",
                "<tr><td>Home interactive</td><td class='num'>215 ms</td></tr></table></body></html>",
            ).joinToString("")
        return """
            {
              "html": "$html",
              "page": {
                "id": "$PAGE_PERF_REPORT",
                "title": "Startup latency report",
                "project": "sikemux",
                "agent": "Lynx",
                "shownAt": ${now - 360_000},
                "versions": 2,
                "life": "kept"
              }
            }
            """.trimIndent()
    }

    private fun snoozePresetsJson(now: Long): String =
        """[{"label":"In 1 hour","until":${now + 3_600_000}},""" +
            """{"label":"Tomorrow morning","until":${now + 43_200_000}}]"""

    private fun fallbackChatJson(): String =
        """{"head":{"title":"Showcase chat","connection":"ready","running":false,""" +
            """"capabilities":{},"permissions":[],"queued":[]},"rows":[]}"""

    private const val CATALOG_JSON =
        """[{"type":"claude","label":"Claude"},{"type":"codex","label":"Codex"}]"""
}

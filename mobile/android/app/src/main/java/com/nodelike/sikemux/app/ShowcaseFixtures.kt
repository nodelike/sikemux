package com.nodelike.sikemux.app

import com.nodelike.sikemux.app.ShowcaseHarness.CALL_DB_MIGRATION
import com.nodelike.sikemux.app.ShowcaseHarness.CALL_PROD_SECRET
import com.nodelike.sikemux.app.ShowcaseHarness.CHAT_ADAPTER_HUNT
import com.nodelike.sikemux.app.ShowcaseHarness.CHAT_CHIEF
import com.nodelike.sikemux.app.ShowcaseHarness.CHAT_PAGE_SHOWN
import com.nodelike.sikemux.app.ShowcaseHarness.CHAT_PAID
import com.nodelike.sikemux.app.ShowcaseHarness.PAGE_DIFF_AUDIT
import com.nodelike.sikemux.app.ShowcaseHarness.PAGE_PERF_REPORT

internal object ShowcaseFixtures {
    fun studioViewJson(now: Long): String =
        """
        {
          "workspace": ${studioWorkspaceJson()},
          "sessions": ${studioSessionsJson(now)},
          "chats": ${studioChatsJson(now)},
          "attentions": [],
          "attention": ${ShowcaseProviders.ATTENTION_SNAPSHOT},
          "recent": [],
          "calls": ${studioCallsJson(now)},
          "inbox": ${studioInboxJson(now)},
          "layout": {},
          "faceStyle": {"on": true, "pack": "glow", "shape": "mixed", "motion": true}
        }
        """.trimIndent()

    fun miniViewJson(now: Long): String =
        """
        {
          "workspace": {
            "projects": [{"id": "proj-front", "name": "sikemux-front", "path": "/Users/demo/proj/sikemux-front", "agents": 1}],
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
            "agents": [
              {
                "agentId": "mini-wren",
                "name": "Wren",
                "cli": "claude",
                "title": "Hero copy pass",
                "titled": true,
                "status": "done",
                "group": "done",
                "label": "Done",
                "unread": false,
                "subagents": 0,
                "tasks": 0,
                "busy": false,
                "failed": false,
                "background": false,
                "project": "proj-front",
                "projectName": "sikemux-front",
                "activeAt": ${now - 300_000},
                "startedAt": ${now - 1_200_000}
              }
            ],
            "projects": {},
            "needs": {}
          },
          "layout": {},
          "faceStyle": {"on": true, "pack": "glow", "shape": "mixed", "motion": true}
        }
        """.trimIndent()

    fun pagesJson(now: Long): String =
        """
        [
          {
            "id": "$PAGE_PERF_REPORT",
            "title": "Startup latency report",
            "project": "sikemux",
            "agent": "Lynx",
            "shownAt": ${now - 360_000},
            "version": 2,
            "versions": 2,
            "latestId": "$PAGE_PERF_REPORT",
            "pinned": true,
            "life": "goes",
            "at": ${now + 7 * 86_400_000L}
          },
          {
            "id": "$PAGE_DIFF_AUDIT",
            "title": "APK size breakdown",
            "project": "sikemux",
            "agent": "Otter",
            "shownAt": ${now - 120_000},
            "versions": 1,
            "life": "goes",
            "at": ${now + 3_600_000}
          }
        ]
        """.trimIndent()

    fun pageHtmlJson(now: Long): String {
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
                "version": 2,
                "versions": 2,
                "latestId": "$PAGE_PERF_REPORT",
                "pinned": true,
                "life": "goes",
                "at": ${now + 7 * 86_400_000L}
              }
            }
            """.trimIndent()
    }

    fun pageVersionsJson(now: Long): String =
        """
        {
          "latestId": "$PAGE_PERF_REPORT",
          "versions": [
            {
              "id": "$PAGE_PERF_REPORT",
              "version": 2,
              "title": "Startup latency report",
              "createdAt": ${now - 360_000},
              "agent": "Lynx",
              "agentId": "$CHAT_PAGE_SHOWN",
              "pinned": true,
              "life": "goes",
              "at": ${now + 7 * 86_400_000L},
              "isLatest": true
            },
            {
              "id": "$PAGE_PERF_REPORT-v1",
              "version": 1,
              "title": "Startup latency report",
              "createdAt": ${now - 2_400_000},
              "agent": "Lynx",
              "agentId": "$CHAT_PAGE_SHOWN",
              "pinned": false,
              "life": "goes",
              "at": ${now + 7 * 86_400_000L},
              "isLatest": false
            }
          ]
        }
        """.trimIndent()

    fun snoozePresetsJson(now: Long): String =
        """[{"label":"In 1 hour","until":${now + 3_600_000}},""" +
            """{"label":"Tomorrow morning","until":${now + 43_200_000}}]"""

    fun fallbackChatJson(): String =
        """{"head":{"title":"Showcase chat","connection":"ready","running":false,"turned":false,""" +
            """"permissionMode":"workspace-write","commands":[],"capabilities":{},"setup":{},""" +
            """"permissions":[],"tasks":[],"runningSubagents":[],"queued":[],"earlierLost":false},"rows":[]}"""

    private fun studioWorkspaceJson(): String =
        """
        {
          "projects": [
            {
              "id": "proj-sikemux", "name": "sikemux", "path": "/Users/demo/proj/sikemux",
              "pinned": true, "chief": "$CHAT_CHIEF", "agents": 3
            }
          ],
          "agents": [${ShowcaseProviders.paidBy("omlx", CHAT_PAID)}],
          "launchers": [
            {
              "id": "claude", "label": "Claude", "provider": "claude",
              "permissionMode": "workspace-write", "configOptions": [],
              "model": ${ShowcaseProviders.CLAUDE_MODELS}, "effort": ${ShowcaseProviders.CLAUDE_EFFORT}
            },
            {
              "id": "codex", "label": "Codex", "provider": "codex",
              "permissionMode": "workspace-write", "configOptions": []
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
            "id": 1, "kind": "task", "running": true, "cols": 120, "rows": 36, "attached": 1,
            "project": "proj-sikemux", "killed": false, "railName": "cargo test -p sikemux-wire",
            "title": "cargo test -p sikemux-wire", "unread": false, "activeAt": ${now - 180_000}
          },
          {
            "id": 2, "kind": "terminal", "running": true, "cols": 120, "rows": 36, "attached": 1,
            "project": "proj-sikemux", "killed": false, "railName": "pnpm dev",
            "title": "pnpm dev", "unread": false, "activeAt": ${now - 640_000}
          }
        ]
        """.trimIndent()

    private fun studioChatsJson(now: Long): String =
        """
        [
          {
            "agentId": "$CHAT_CHIEF", "name": "Chief", "provider": "claude", "title": "Chief of Staff",
            "cwd": "/Users/demo/proj/sikemux", "state": "ready", "running": true,
            "pendingPermissions": [], "permissionMode": "bypass", "unread": false, "activeAt": ${now - 30_000}
          },
          {
            "agentId": "$CHAT_ADAPTER_HUNT", "name": "Otter", "provider": "claude", "title": "Find the adapter leak",
            "cwd": "/Users/demo/proj/sikemux", "state": "ready", "running": false,
            "pendingPermissions": [], "permissionMode": "workspace-write", "unread": true, "activeAt": ${now - 120_000}
          },
          {
            "agentId": "$CHAT_PAGE_SHOWN", "name": "Lynx", "provider": "codex", "title": "Startup latency report",
            "cwd": "/Users/demo/proj/sikemux", "state": "ready", "running": true,
            "pendingPermissions": [], "permissionMode": "workspace-write", "unread": false, "activeAt": ${now - 60_000}
          }
        ]
        """.trimIndent()

    private fun studioCallsJson(now: Long): String =
        """
        [
          {
            "id": "$CALL_DB_MIGRATION", "kind": "taste", "headline": "Run index migration now?",
            "question": "The new index migration takes about 40 seconds. Should I apply it now?",
            "state": "open", "canHandBack": true, "raisedAt": ${now - 240_000},
            "project": "/Users/demo/proj/sikemux",
            "asker": {"agentId": "$CHAT_ADAPTER_HUNT", "name": "Otter", "cli": "claude"},
            "pick": "yes", "against": "Holds a brief table lock during index creation.",
            "options": [
              {"id": "yes", "label": "Apply migration", "detail": "Runs migration and verifies row counts"},
              {"id": "wait", "label": "Wait for review", "detail": "Leaves schema untouched"}
            ]
          },
          {
            "id": "$CALL_PROD_SECRET", "kind": "production", "headline": "Enter production deploy token",
            "question": "Paste the rotated deploy token to roll out release 0.2.2.",
            "state": "open", "canHandBack": false, "secret": true,
            "action": "sikemux-deploy --env production --release 0.2.2",
            "raisedAt": ${now - 90_000}, "project": "/Users/demo/proj/sikemux",
            "asker": {"agentId": "$CHAT_CHIEF", "name": "Chief", "cli": "claude", "chief": true},
            "options": []
          }
        ]
        """.trimIndent()

    private fun studioInboxJson(now: Long): String =
        """
        {
          "items": [], "working": 2, "away": false, "agentMessages": {}, "remoteAgents": [],
          "agents": [
            {
              "agentId": "$CHAT_CHIEF", "chief": true, "name": "Chief", "cli": "claude",
              "title": "Chief of Staff", "titled": true, "status": "working", "group": "working",
              "label": "Working", "unread": false, "subagents": 2, "tasks": 1, "busy": true,
              "failed": false, "background": false, "project": "proj-sikemux", "projectName": "sikemux",
              "activeAt": ${now - 30_000}, "startedAt": ${now - 900_000},
              "turn": {"state": "working", "since": ${now - 30_000}, "on": "Coordinating release checks"}
            },
            {
              "agentId": "$CHAT_ADAPTER_HUNT", "lead": "$CHAT_CHIEF", "name": "Otter", "cli": "claude",
              "title": "Find the adapter leak", "titled": true, "status": "blocked", "group": "blocked",
              "label": "Needs you", "unread": true, "subagents": 0, "tasks": 0, "busy": true,
              "failed": false, "background": false, "project": "proj-sikemux", "projectName": "sikemux",
              "activeAt": ${now - 120_000}, "startedAt": ${now - 720_000},
              "turn": {"state": "needsYou", "since": ${now - 240_000}}
            },
            {
              "agentId": "$CHAT_PAGE_SHOWN", "lead": "$CHAT_CHIEF", "name": "Lynx", "cli": "codex",
              "title": "Startup latency report", "titled": true, "status": "working", "group": "working",
              "label": "Working", "unread": false, "subagents": 1, "tasks": 1, "busy": true,
              "failed": false, "background": false, "project": "proj-sikemux", "projectName": "sikemux",
              "activeAt": ${now - 60_000}, "startedAt": ${now - 540_000},
              "turn": {"state": "working", "since": ${now - 60_000}, "on": "Measuring cold start"}
            }
          ],
          "projects": {}, "needs": {"proj-sikemux": 2}
        }
        """.trimIndent()

    const val CATALOG_JSON =
        """[
          {"type":"claude","label":"Claude","about":"Anthropic","command":"claude","brand":"#D97757",
           "featured":true,"accounts":true,"usage":true,"deletableChats":true,"resumesByPath":false,
           "relocatableSessions":false,"bypass":true,"terminalBypass":true,"commitModels":[],"efforts":[]},
          {"type":"codex","label":"Codex","about":"OpenAI","command":"codex","brand":"#10A37F",
           "featured":true,"accounts":true,"usage":true,"deletableChats":true,"resumesByPath":false,
           "relocatableSessions":false,"bypass":true,"terminalBypass":true,"commitModels":[],"efforts":[]}
        ]"""
}

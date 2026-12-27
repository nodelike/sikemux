package com.nodelike.sikemux.app

import android.app.Activity
import com.nodelike.sikemux.auth.AccountHosts
import com.nodelike.sikemux.auth.AccountProblem
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.AccountState
import com.nodelike.sikemux.auth.DevicePlatform
import com.nodelike.sikemux.auth.DeviceRole
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.auth.ServerReach
import com.nodelike.sikemux.auth.ServerSummary
import com.nodelike.sikemux.auth.Servers
import com.nodelike.sikemux.auth.WireDevice
import com.nodelike.sikemux.core.AuthConfig
import com.nodelike.sikemux.core.AuthConfigDiscovery
import com.nodelike.sikemux.core.AuthMode
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.OidcAuthConfig
import com.nodelike.sikemux.core.OidcProviderKind
import com.nodelike.sikemux.core.OrgProjectLink
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.core.ServerDiscoveryException
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.core.ServerInviteUri
import com.nodelike.sikemux.core.ShowcaseWorld
import com.nodelike.sikemux.core.SpaceInfo
import com.nodelike.sikemux.core.WireJson
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.decodeFromJsonElement
import kotlinx.serialization.json.encodeToJsonElement
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put
import java.io.File

/** The servers a showcase file in `mobile/showcase/servers/` lists, and what looking one up answers. */
@Serializable
internal data class ShowcaseServerFile(
    val signedOut: Boolean = false,
    val servers: List<Server> = emptyList(),
    val discover: Map<String, Found> = emptyMap(),
) {
    /** A host is "main", for the pretend hosts the showcase already has, or one the file makes up. */
    @Serializable
    data class Server(
        val origin: String,
        val name: String? = null,
        val icon: String? = null,
        val provider: OidcProviderKind = OidcProviderKind.Unknown,
        val state: State,
        val hosts: List<JsonElement> = emptyList(),
    ) {
        val id: ServerId get() = if (origin == CLOUD) ServerId.CLOUD else checkNotNull(ServerId.fromOrigin(origin))

        val madeUp: List<Host> get() = hosts.filterIsInstance<JsonObject>().map(WireJson::decodeFromJsonElement)

        val hasMain: Boolean get() = hosts.any { it is JsonPrimitive }
    }

    @Serializable
    data class Host(
        val core: String,
        val name: String,
        val projects: List<Project>,
        val spaces: List<SpaceInfo> = emptyList(),
    )

    @Serializable
    data class Project(
        val name: String,
        val orgProject: OrgProjectLink? = null,
        val spaceHome: Boolean = false,
    )

    @Serializable
    data class Found(
        val origin: String,
        val name: String,
        val icon: String? = null,
        val provider: OidcProviderKind,
    )

    @Serializable
    enum class State(val reach: ServerReach) {
        @SerialName("connected")
        Connected(ServerReach.Connected),

        @SerialName("connecting")
        Connecting(ServerReach.Connecting),

        @SerialName("unreachable")
        Unreachable(ServerReach.Unreachable),

        @SerialName("authExpired")
        AuthExpired(ServerReach.AuthExpired),

        @SerialName("pendingApproval")
        PendingApproval(ServerReach.PendingApproval),

        @SerialName("signedOut")
        SignedOut(ServerReach.SignedOut),
    }

    /** The showcase with the file's hosts in it; those of a server that isn't connected only have their last view. */
    fun addTo(world: ShowcaseWorld): ShowcaseWorld {
        val signedIn = servers.filter { it.state != State.SignedOut }
        val main = world.paired.takeIf { signedIn.any(Server::hasMain) }.orEmpty()
        val made =
            signedIn.flatMap { server ->
                server.madeUp.map { host ->
                    PairedDevice(
                        core = host.core,
                        access = DeviceAccess.FULL,
                        pairedAt = PAIRED_AT,
                        name = host.name,
                        serverId = server.id.value,
                    )
                }
            }
        val hosts = signedIn.flatMap(Server::madeUp)
        return world.copy(
            paired = main + made,
            viewsByCore = world.viewsByCore + hosts.associate { it.core to viewOf(it, world) },
            hostJsonByCore = world.hostJsonByCore + hosts.associate { it.core to hostOf(it) },
            offline =
                signedIn.filter { it.state != State.Connected }.flatMap { server ->
                    server.madeUp.map(Host::core)
                }.toSet(),
        )
    }

    private fun hostOf(host: Host): String =
        buildJsonObject {
            put("name", host.name)
            put("home", "/home/dev")
            put("access", "full")
        }.toString()

    // The first pretend host's look and agents to start, with this host's projects and nothing running.
    private fun viewOf(
        host: Host,
        world: ShowcaseWorld,
    ): String {
        val main = WireJson.parseToJsonElement(world.viewFor(world.paired.first().core)).jsonObject
        val workspace = main.getValue("workspace").jsonObject
        val shown =
            mapOf(
                "projects" to JsonArray(host.projects.map(::projectOf)),
                "spaces" to WireJson.encodeToJsonElement(host.spaces),
            )
        val none = JsonArray(emptyList())
        val quiet = listOf("calls", "sessions", "chats", "attentions", "recent").filter(main::containsKey)
        return JsonObject(
            main + quiet.associateWith { none } +
                mapOf(
                    "workspace" to JsonObject(workspace + shown),
                    "inbox" to WireJson.parseToJsonElement(EMPTY_INBOX),
                ),
        ).toString()
    }

    private fun projectOf(project: Project): JsonObject =
        buildJsonObject {
            put("id", "p-${project.name}")
            put("name", project.name)
            put("path", "/home/dev/${project.name}")
            put("agents", 0)
            put("spaceHome", project.spaceHome)
            project.orgProject?.let { put("orgProject", WireJson.encodeToJsonElement(it)) }
        }

    companion object {
        const val CLOUD = "cloud"
        private const val PAIRED_AT = 1_760_000_000_000L
        private const val EMPTY_INBOX =
            """{"items":[],"working":0,"away":false,"agentMessages":{},"remoteAgents":[],""" +
                """"agents":[],"projects":{},"needs":{}}"""

        fun read(path: String): ShowcaseServerFile = WireJson.decodeFromString(File(path).readText())

        /** What the showcase shows when no file says otherwise: Sikemux Cloud with the pretend hosts. */
        val cloudOnly =
            ShowcaseServerFile(
                servers = listOf(Server(CLOUD, state = State.Connected, hosts = listOf(JsonPrimitive("main")))),
            )
    }
}

/** Servers that only exist on this phone, moving between the states a file gives them. */
internal class ShowcaseServers(
    private val file: ShowcaseServerFile,
    private val main: List<PairedDevice>,
) : Servers {
    override val all = MutableStateFlow(file.servers.map { summary(it, it.state.reach) })

    override suspend fun find(urlOrEmail: String): DiscoveredServer {
        delay(LOOK_UP_MILLIS)
        val typed = urlOrEmail.trim().lowercase()
        val url = "https://${typed.substringAfter("://")}"
        val origin = ServerInviteUri.parse(urlOrEmail.trim())?.origin ?: ServerId.canonicalOrigin(url)
        val found =
            file.discover[typed.substringAfterLast('@')] ?: file.discover.values.firstOrNull { it.origin == origin }
        val id = found?.let { ServerId.fromOrigin(it.origin) }
        if (found == null || id == null) {
            val domain = AuthConfigDiscovery.extractEmailDomain(typed)
            throw ServerDiscoveryException(
                domain?.let { "No Sikemux server found for $it." } ?: "Can't reach server. Check the URL and network.",
            )
        }
        return DiscoveredServer(found.origin, id, configOf(found.origin, found.name, found.icon, found.provider))
    }

    override suspend fun signIn(
        found: DiscoveredServer,
        activity: Activity,
    ) {
        delay(ANSWER_MILLIS)
        val kind = found.config.oidc?.providerKind ?: OidcProviderKind.Oidc
        val server =
            file.servers.firstOrNull { it.id == found.serverId }
                ?: ShowcaseServerFile.Server(
                    found.origin,
                    found.config.serverName,
                    found.config.iconUrl,
                    kind,
                    ShowcaseServerFile.State.Connected,
                )
        all.update { known -> known.filter { it.id != found.serverId } + summary(server, ServerReach.Connected) }
    }

    override suspend fun signInAgain(
        id: ServerId,
        activity: Activity,
    ) {
        delay(ANSWER_MILLIS)
        move(id, ServerReach.Connected)
    }

    override suspend fun retry(id: ServerId): ServerReach {
        move(id, ServerReach.Connecting)
        delay(ANSWER_MILLIS)
        val offline = file.servers.any { it.id == id && it.state == ShowcaseServerFile.State.Unreachable }
        val reach = if (offline) ServerReach.Unreachable else ServerReach.Connected
        move(id, reach)
        return reach
    }

    override suspend fun signOut(id: ServerId): String? {
        delay(ANSWER_MILLIS)
        move(id, ServerReach.SignedOut)
        return null
    }

    override suspend fun signOutAnyway(id: ServerId) = move(id, ServerReach.SignedOut)

    override suspend fun remove(id: ServerId) = all.update { known -> known.filter { it.id != id } }

    override suspend fun deviceKey(id: ServerId): String = ShowcaseWorld.STUDIO_CORE

    private fun move(
        id: ServerId,
        reach: ServerReach,
    ) = all.update { known ->
        val server = file.servers.firstOrNull { it.id == id }
        known.map { if (it.id == id && server != null) summary(server, reach) else it }
    }

    private fun summary(
        server: ShowcaseServerFile.Server,
        reach: ServerReach,
    ): ServerSummary {
        val name = server.name ?: "Sikemux Cloud"
        val pretend = main.takeIf { server.hasMain }.orEmpty().map { deviceOf(it.core, it.displayName) }
        val hosts = pretend + server.madeUp.map { deviceOf(it.core, it.name) }
        val state = stateOf(reach, hosts)
        val config =
            if (server.id.isCloud) AuthConfig() else configOf(server.origin, name, server.icon, server.provider)
        return ServerSummary(
            id = server.id,
            origin = if (server.id.isCloud) "https://api.sikemux.com" else server.origin,
            displayName = name,
            iconUrl = server.icon,
            authMode = config.effectiveAuthMode,
            authConfig = config,
            accountState = state,
            registration = (state as? AccountState.SignedIn)?.registration,
            hostCount = hosts.size,
            isCloud = server.id.isCloud,
            pushEnabled = false,
        )
    }
}

private const val LOOK_UP_MILLIS = 1_500L
private const val ANSWER_MILLIS = 1_000L

private val DEMO_PROFILE = AccountProfile("showcase", "Demo User", null, "Showcase", signsInWithApple = false)

private fun stateOf(
    reach: ServerReach,
    hosts: List<WireDevice>,
): AccountState {
    val listed = AccountHosts(hosts, loaded = true)
    return when (reach) {
        ServerReach.Connected -> AccountState.SignedIn(DEMO_PROFILE, Registration.Registered, listed)
        ServerReach.Connecting -> AccountState.SignedIn(DEMO_PROFILE, Registration.Registering, listed)
        ServerReach.Unreachable ->
            AccountState.SignedIn(
                DEMO_PROFILE,
                Registration.Registered,
                listed.copy(problem = AccountProblem.OFFLINE),
            )
        ServerReach.AuthExpired -> AccountState.Expired(DEMO_PROFILE, listed)
        ServerReach.PendingApproval -> AccountState.SignedIn(DEMO_PROFILE, Registration.PendingApproval(""), listed)
        ServerReach.SignedOut -> AccountState.SignedOut(null)
    }
}

private fun deviceOf(
    core: String,
    name: String,
) = WireDevice(core, DeviceRole.Host, name, DevicePlatform.Linux, createdAt = "2026-11-01T09:00:00.000Z")

private fun configOf(
    origin: String,
    name: String,
    icon: String?,
    provider: OidcProviderKind,
) = AuthConfig(
    serverName = name,
    iconUrl = icon,
    provider = AuthMode.Oidc,
    apiOrigin = origin,
    oidc = OidcAuthConfig(providerKind = provider),
)

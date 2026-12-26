package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable

/** An organization as a host names it. */
@Immutable
data class ServerOrg(
    val id: String,
    val name: String,
    val logo: String? = null,
)

/** What the person may do in an org's project, the most allowed first. */
enum class ProjectAccess(val word: String?) {
    Open(null),
    ViewOnly("View only"),
    Archived("Archived"),
    Ended("Not shared any more"),
    ;

    val isOver: Boolean get() = this == Archived || this == Ended
}

/** The org whose catalog holds a project. It stays with the project after the person's access ends. */
@Immutable
data class ProjectOrg(
    val org: ServerOrg,
    val access: ProjectAccess,
)

/** The same project on two hosts: the one that allows more, as it heard from the org last. */
fun betterOrg(
    one: ProjectOrg?,
    other: ProjectOrg?,
): ProjectOrg? = listOfNotNull(one, other).minByOrNull(ProjectOrg::access)

/** What makes the same project on several hosts one row; null when it is only on its own host. */
val ProjectInfo.foldKey: String?
    get() =
        orgProject?.orgProjectId?.takeIf(String::isNotEmpty)?.let { "org:$it" }
            ?: identity?.takeIf(String::isNotEmpty)?.let { "id:$it" }

private val OrgProjectLink.access: ProjectAccess
    get() =
        when {
            orgSyncState == OrgSyncState.REVOKED -> ProjectAccess.Ended
            orgSyncState == OrgSyncState.ARCHIVED -> ProjectAccess.Archived
            role == ProjectRole.VIEWER || canWrite != true -> ProjectAccess.ViewOnly
            else -> ProjectAccess.Open
        }

/** A Space's home holds its chief and is no project of the person's. */
val Workspace.shownProjects: List<ProjectInfo> get() = projects.filter { it.spaceHome != true }

fun Workspace.orgOf(project: ProjectInfo): ProjectOrg? {
    val link = project.orgProject ?: return null
    val name = link.orgName ?: spaces.orEmpty().firstOrNull { it.orgId == link.orgId }?.name
    return ProjectOrg(
        org = ServerOrg(link.orgId, name?.takeIf(String::isNotBlank) ?: "Organization", link.orgLogo),
        access = link.access,
    )
}

/** The orgs the person is in here: those that share a project, and those with a Space and none yet. */
private val Workspace.orgs: List<ServerOrg>
    get() {
        val sharing = projects.mapNotNull(::orgOf).filter { it.access != ProjectAccess.Ended }.map(ProjectOrg::org)
        val spaced = spaces.orEmpty().mapNotNull { space -> space.orgId?.let { ServerOrg(it, space.name) } }
        return sharing + spaced
    }

/** The orgs on each server's hosts. */
fun orgsByServer(
    devices: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
): Map<ServerId, List<ServerOrg>> =
    devices.groupBy(PairedDevice::owningServerId).mapValues { (_, owned) ->
        owned
            .flatMap { snapshots[it.core]?.view?.workspace?.orgs.orEmpty() }
            .sortedBy { it.logo == null }
            .distinctBy(ServerOrg::id)
            .sortedBy { it.name.lowercase() }
    }

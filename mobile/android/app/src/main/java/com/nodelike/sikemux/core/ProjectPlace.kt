package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable

/** What a project or a Space is marked with, wherever it is named. */
@Immutable
sealed interface PlaceMark {
    @Immutable
    data class Org(val org: ProjectOrg) : PlaceMark

    /** A Space's own icon, by the name the core gives it. */
    @Immutable
    data class Icon(val name: String?) : PlaceMark

    /** A project that is not in an org's catalog. */
    data object Folder : PlaceMark
}

/** Where an agent works, by the name and mark the person knows it by. */
@Immutable
data class ProjectPlace(
    val name: String,
    val mark: PlaceMark = PlaceMark.Folder,
)

/** The project's own name and mark, or those of the Space whose home it is. */
fun DeviceView.placeOf(project: ProjectInfo): ProjectPlace {
    val space =
        if (project.spaceHome == true) {
            workspace.spaces.orEmpty().firstOrNull { "space-home:${it.id}" == project.id }
        } else {
            null
        }
    if (space == null) {
        val org = workspace.orgOf(project)
        return ProjectPlace(project.name, if (org == null) PlaceMark.Folder else PlaceMark.Org(org))
    }
    val org = orgOf(space) ?: return ProjectPlace(space.name, PlaceMark.Icon(space.icon))
    return ProjectPlace(org.name, PlaceMark.Org(ProjectOrg(org, ProjectAccess.Open)))
}

/** The place at [path], as an ask names its project. A project this host has not listed goes by its folder's name. */
fun DeviceView.placeAt(path: String): ProjectPlace? {
    if (path.isBlank()) return null
    return workspace.projects.firstOrNull { it.path == path }?.let(::placeOf)
        ?: ProjectPlace(path.trimEnd('/').substringAfterLast('/'))
}

/** Every project's place by its id, a Space's home among them. */
val DeviceView.places: Map<String, ProjectPlace>
    get() = workspace.projects.associate { it.id to placeOf(it) }

private fun DeviceView.orgOf(space: SpaceInfo): ServerOrg? {
    val id = space.orgId ?: return null
    account?.orgs?.firstOrNull { it.id == id }?.let { return ServerOrg(it.id, it.name, it.logo) }
    return workspace.projects.firstNotNullOfOrNull { project -> workspace.orgOf(project)?.org?.takeIf { it.id == id } }
}

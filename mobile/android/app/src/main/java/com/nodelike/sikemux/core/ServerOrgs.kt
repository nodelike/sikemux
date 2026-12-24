package com.nodelike.sikemux.core

/** The orgs each server holds: the ones sharing a project on a host it owns. */
fun orgsByServer(
    devices: List<PairedDevice>,
    snapshots: Map<String, HostSnapshot>,
): Map<ServerId, List<SharedOrg>> =
    devices.groupBy(PairedDevice::owningServerId).mapValues { (_, owned) ->
        owned
            .flatMap { snapshots[it.core]?.view?.workspace?.projects.orEmpty() }
            .mapNotNull(ProjectInfo::shared)
            .distinctBy(SharedOrg::org)
            .sortedBy { it.name.lowercase() }
    }

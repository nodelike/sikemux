package com.nodelike.sikemux.core

interface ServerDeviceResolver {
    fun identityStoreFor(serverId: ServerId): DeviceIdentityStore

    fun relayDirectoryFor(serverId: ServerId): RelayDirectory

    fun allIdentityStores(): Collection<DeviceIdentityStore>

    fun allRelayDirectories(): Collection<RelayDirectory>
}

class SingleServerDeviceResolver(
    private val identityStore: DeviceIdentityStore,
    private val relayDirectory: RelayDirectory,
) : ServerDeviceResolver {
    override fun identityStoreFor(serverId: ServerId): DeviceIdentityStore = identityStore

    override fun relayDirectoryFor(serverId: ServerId): RelayDirectory = relayDirectory

    override fun allIdentityStores(): Collection<DeviceIdentityStore> = listOf(identityStore)

    override fun allRelayDirectories(): Collection<RelayDirectory> = listOf(relayDirectory)
}

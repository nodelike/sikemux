package com.nodelike.sikemux.home

import com.nodelike.sikemux.auth.DevicePlatform
import com.nodelike.sikemux.core.DeviceAccess
import com.nodelike.sikemux.core.HostKind
import com.nodelike.sikemux.core.PairedDevice
import com.nodelike.sikemux.design.PhoneIcons
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test

class HostKindTest {
    @Test
    fun `linux sikemux hosts without an explicit kind default to laptop`() {
        val accountHost =
            AccountHostInfo(
                key = "core-linux",
                name = "nexus",
                platform = DevicePlatform.Linux,
            )
        assertEquals(HostKind.LAPTOP, accountHost.hostKind)

        val pairedLinuxLaptop =
            PairedDevice(
                core = "core-linux",
                access = DeviceAccess.FULL,
                pairedAt = 0L,
                name = "nexus",
                model = "ThinkPad X1 Carbon",
                hostKind = null,
            )
        assertEquals(HostKind.LAPTOP, pairedLinuxLaptop.kind)
        assertEquals(HostKind.LAPTOP, resolveHostKind(viewKind = null, infoKind = null, savedKind = null))
        assertEquals(PhoneIcons.Laptop, hostKindIcon(HostKind.UNKNOWN))
    }

    @Test
    fun `explicit server kind from core renders as server`() {
        assertEquals(HostKind.SERVER, resolveHostKind(viewKind = HostKind.SERVER))
        assertEquals(HostKind.SERVER, resolveHostKind(infoKind = HostKind.SERVER))
        assertEquals(HostKind.SERVER, resolveHostKind(savedKind = HostKind.SERVER))
        assertEquals(PhoneIcons.Server, hostKindIcon(HostKind.SERVER))
    }
}

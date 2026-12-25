package com.nodelike.sikemux.core

import androidx.compose.runtime.Immutable

/** What an agent needs done on its host before it can work there. Neither can be done from a phone. */
enum class AgentNeed(
    /** Beside an account in a list. */
    val mark: String,
) {
    SignIn("Signed out"),
    Install("Not installed"),
    ;

    fun title(
        agent: String,
        host: String,
    ): String =
        when (this) {
            SignIn -> "Sign in to $agent on $host"
            Install -> "Install $agent on $host"
        }
}

val LauncherInfo.need: AgentNeed?
    get() =
        when (status) {
            "signedOut" -> AgentNeed.SignIn
            "missing" -> AgentNeed.Install
            else -> null
        }

/** The names a host gives one agent: "Claude", and "Claude · Work" where it has several accounts. */
@Immutable
data class AgentNames(
    val label: String,
    val launchers: List<String> = emptyList(),
) {
    fun on(account: NamedAccount?): String =
        account?.let { "$label · ${it.label}" }?.takeIf { it in launchers } ?: label
}

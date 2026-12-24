package com.nodelike.sikemux.auth

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.provider.MediaStore
import androidx.activity.compose.BackHandler
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.AuthConfigDiscovery
import com.nodelike.sikemux.core.DiscoveredServer
import com.nodelike.sikemux.core.ServerId
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.LogoTile
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.HapticEngine
import com.nodelike.sikemux.haptics.LocalHaptics
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** Mail anyone can have, so no company answers for it. */
private val PERSONAL_MAIL =
    setOf(
        "gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com", "msn.com", "icloud.com", "me.com",
        "mac.com", "yahoo.com", "ymail.com", "aol.com", "proton.me", "protonmail.com", "pm.me", "gmx.com",
        "gmx.net", "fastmail.com", "hey.com", "zoho.com", "mail.com", "yandex.com", "qq.com", "163.com",
    )

@Stable
private class ServerFormState(
    startEmail: String,
    private val signIn: ServerSignIn,
    private val servers: Servers,
    private val haptics: HapticEngine,
    private val scope: CoroutineScope,
) {
    var email by mutableStateOf(startEmail)
        private set
    var address by mutableStateOf("")
        private set
    var byAddress by mutableStateOf(false)
        private set
    var found by mutableStateOf<DiscoveredServer?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var lookingUp by mutableStateOf<String?>(null)
        private set
    var problem by mutableStateOf<String?>(null)
        private set

    fun typeEmail(typed: String) {
        email = typed
        problem = null
    }

    fun typeAddress(typed: String) {
        address = typed
        problem = null
    }

    fun turn() {
        haptics.select()
        byAddress = !byAddress
        problem = null
    }

    fun startOver() {
        found = null
        problem = null
    }

    fun lookUp(onCloud: suspend (String) -> Unit) {
        if (busy || email.isBlank()) return
        val domain = AuthConfigDiscovery.extractEmailDomain(email)
        if (domain == null) {
            problem = "Enter your full email address"
            haptics.errorReject()
            return
        }
        work {
            var refusal: String? = null
            val server = if (domain in PERSONAL_MAIL) null else companyOf(domain) { refusal = it }
            val cloud = servers.all.value.firstOrNull { it.isCloud && it.isSignedIn }
            when {
                server != null -> show(server)
                cloud != null -> problem = refusal ?: alreadySignedInTo(cloud.displayName)
                else -> onCloud(email.trim())
            }
        }
    }

    // An address no server answers for is Sikemux Cloud's to sign in, and so is one that could not be looked up.
    private suspend fun companyOf(
        domain: String,
        onRefusal: (String) -> Unit,
    ): DiscoveredServer? {
        lookingUp = domain
        var server: DiscoveredServer? = null
        try {
            attempt(onRefusal) { server = signIn.find(email).takeIf { !it.serverId.isCloud } }
        } finally {
            lookingUp = null
        }
        return server
    }

    fun connect() {
        if (busy || address.isBlank()) return
        work {
            show(signIn.find(address))
        }
    }

    private fun show(server: DiscoveredServer) {
        val known = servers.all.value.firstOrNull { it.id == server.serverId && it.isSignedIn }
        when {
            known != null -> problem = alreadySignedInTo(known.displayName)
            server.serverId.isCloud -> byAddress = false
            else -> found = server
        }
    }

    fun join(
        server: DiscoveredServer,
        activity: Activity,
        onJoined: (ServerId) -> Unit,
    ) = work {
        signIn.join(server, activity)
        onJoined(server.serverId)
    }

    fun openCamera(context: Context) {
        haptics.select()
        try {
            context.startActivity(Intent(MediaStore.INTENT_ACTION_STILL_IMAGE_CAMERA))
        } catch (ignored: ActivityNotFoundException) {
            problem = "This phone has no camera app to scan with."
        }
    }

    private fun work(step: suspend () -> Unit) {
        haptics.select()
        busy = true
        problem = null
        scope.launch {
            try {
                attempt({ problem = it }, step)
            } finally {
                busy = false
            }
            if (problem != null) haptics.errorReject()
        }
    }
}

/**
 * Asks for an email address, finds the company server it belongs to and signs in there. An address no company server
 * answers for goes on with Sikemux Cloud. `compact` is for a sheet, and `heading` sits on top until a server is found.
 */
@Composable
fun ServerForm(
    servers: Servers,
    onCloud: suspend (String) -> Unit,
    onJoined: (ServerId) -> Unit,
    startEmail: String = "",
    compact: Boolean = false,
    heading: @Composable () -> Unit,
) {
    val signIn = rememberServerSignIn(servers)
    val haptics = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val state = remember(servers) { ServerFormState(startEmail, signIn, servers, haptics, scope) }
    val found = state.found
    BackHandler(enabled = found != null && !state.busy) { state.startOver() }
    if (found != null) {
        if (compact) {
            SheetHeading(found.name, YOUR_COMPANYS) { LogoTile(found.name, found.config.iconUrl, 48.dp) }
        } else {
            FormHeading(found.name, YOUR_COMPANYS) { LogoTile(found.name, found.config.iconUrl, 72.dp) }
        }
    } else {
        heading()
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        modifier =
            Modifier
                .fillMaxWidth()
                .padding(top = if (compact) 14.dp else 22.dp)
                .animateContentSize(if (SikemuxTheme.reducedMotion) snap() else tween(TURN_MILLIS)),
    ) {
        if (found != null) {
            FoundServer(state, found, onJoined)
        } else {
            if (state.byAddress) AddressFields(state) else EmailFields(state, startEmail.isEmpty(), onCloud)
            AddressToggle(state)
        }
    }
}

private const val YOUR_COMPANYS = "Your company's Sikemux server"
private const val TURN_MILLIS = 180

@Composable
private fun EmailFields(
    state: ServerFormState,
    autoFocus: Boolean,
    onCloud: suspend (String) -> Unit,
) {
    val submit = { state.lookUp(onCloud) }
    Column {
        AuthField(
            value = state.email,
            onValueChange = state::typeEmail,
            placeholder = "Work or personal email",
            icon = PhoneIcons.Mail,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Email, imeAction = ImeAction.Next),
            onDone = submit,
            enabled = !state.busy,
            autoFocus = autoFocus,
            roomy = true,
        )
        state.problem?.let { ProblemLine(it) }
    }
    ActionButton(
        title = state.lookingUp?.let { "Looking up $it" } ?: "Continue",
        onClick = submit,
        kind = ButtonKind.Accent,
        busy = state.busy,
        enabled = state.email.isNotBlank(),
        roomy = true,
    )
}

@Composable
private fun AddressFields(state: ServerFormState) {
    val context = LocalContext.current
    Column {
        AuthField(
            value = state.address,
            onValueChange = state::typeAddress,
            placeholder = "Server URL",
            icon = PhoneIcons.Link,
            keyboard = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
            onDone = state::connect,
            enabled = !state.busy,
            autoFocus = true,
            textStyle = SikemuxTheme.typography.mono(14f),
            roomy = true,
        )
        val problem = state.problem
        if (problem != null) {
            ProblemLine(problem)
        } else {
            Text(
                "Paste the link from your company's Sikemux page.",
                style = SikemuxTheme.typography.meta,
                color = SikemuxTheme.palette.tertiary,
                modifier = Modifier.padding(start = SikemuxSpace.s0, top = SikemuxSpace.s2h),
            )
        }
    }
    ActionButton(
        title = "Connect",
        onClick = state::connect,
        kind = ButtonKind.Accent,
        busy = state.busy,
        enabled = state.address.isNotBlank(),
        roomy = true,
    )
    ActionButton(
        title = "Scan QR code",
        onClick = { state.openCamera(context) },
        enabled = !state.busy,
        roomy = true,
        leadingIcon = { Icon(PhoneIcons.Qr, contentDescription = null, modifier = Modifier.size(18.dp)) },
    )
}

@Composable
private fun AddressToggle(state: ServerFormState) {
    val turned by animateFloatAsState(
        targetValue = if (state.byAddress) -90f else 90f,
        animationSpec = if (SikemuxTheme.reducedMotion) snap() else tween(TURN_MILLIS),
        label = "addressChevron",
    )
    WordButton(
        title = if (state.byAddress) "Use email instead" else "Use a server URL instead",
        onClick = state::turn,
        enabled = !state.busy,
    ) {
        Icon(
            PhoneIcons.Chevron,
            contentDescription = null,
            tint = SikemuxTheme.palette.secondary,
            modifier = Modifier.size(14.dp).rotate(turned),
        )
    }
}

@Composable
private fun FoundServer(
    state: ServerFormState,
    server: DiscoveredServer,
    onJoined: (ServerId) -> Unit,
) {
    val activity = LocalContext.current.activity()
    val focus = LocalFocusManager.current
    LaunchedEffect(server) { focus.clearFocus() }
    VerifiedHost(server.host)
    val provider = server.config.signInProvider
    if (provider == null) {
        NoSignInLine()
    } else {
        ActionButton(
            title = "Continue with ${provider.name}",
            onClick = { activity?.let { state.join(server, it, onJoined) } },
            kind = ButtonKind.Primary,
            busy = state.busy,
            roomy = true,
            leadingIcon = { ProviderMark(provider, 18.dp) },
        )
    }
    state.problem?.let { ProblemLine(it, centred = true) }
    WordButton(
        title = if (state.byAddress) "Use a different server" else "Use a different email",
        onClick = state::startOver,
        enabled = !state.busy,
    )
}

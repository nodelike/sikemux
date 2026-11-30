package com.nodelike.sikemux.settings

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.design.AccountAvatar
import com.nodelike.sikemux.design.ActionButton
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.ButtonKind
import com.nodelike.sikemux.design.ListRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxRadius
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.SwitchListRow
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.lock.LockRow
import com.nodelike.sikemux.lock.LockStore
import com.nodelike.sikemux.updates.UpdateAccountRow
import com.nodelike.sikemux.updates.UpdateState
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

private sealed interface Leaving {
    data object Here : Leaving

    data object Going : Leaving

    data class Unconfirmed(
        val problem: String,
    ) : Leaving
}

/** The account and this phone: who is signed in, the phone's settings, and signing out or deleting the account. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AccountSheet(
    profile: AccountProfile,
    registration: Registration,
    actions: AccountActions,
    lock: LockStore,
    updates: StateFlow<UpdateState>,
    haptics: HapticsPref,
    crashReports: CrashReports,
    onNotifications: () -> Unit,
    onCheckUpdates: () -> Unit,
    onUpdate: () -> Unit,
    onDelete: () -> Unit,
    onClose: () -> Unit,
    onOpened: () -> Unit = {},
) {
    val engine = LocalHaptics.current
    val scope = rememberCoroutineScope()
    val phone by produceState<ThisPhone?>(null, actions) { value = actions.phone() }
    val staff by produceState(false, actions) { value = actions.staff() }
    val update by updates.collectAsState()
    val hapticsOn by haptics.on.collectAsState()
    val sharing by crashReports.shared.collectAsState()
    var leaving by remember { mutableStateOf<Leaving>(Leaving.Here) }

    LaunchedEffect(Unit) { onOpened() }

    fun signOut() {
        leaving = Leaving.Going
        scope.launch { leaving = actions.signOut()?.let(Leaving::Unconfirmed) ?: Leaving.Here }
    }

    SikemuxSheet(onDismissRequest = onClose) {
        Header(profile)
        PhoneRow(phone, registration, actions::retryRegistration)
        CardRow {
            ListRow(
                title = "Notifications",
                onClick = {
                    engine.tabSwitch()
                    onNotifications()
                },
                mark = { BrandMark(PhoneIcons.Bell, tint = SikemuxTheme.palette.secondary) },
                end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
            )
        }
        LockRow(store = lock)
        SwitchListRow(
            title = "Haptics",
            checked = hapticsOn,
            onCheckedChange = { next ->
                haptics.set(next)
                if (next) engine.askApprove()
            },
            icon = { BrandMark(PhoneIcons.Tap) },
        )
        if (crashReports.offered) {
            SwitchListRow(
                title = "Send crash reports",
                checked = sharing,
                onCheckedChange = { next ->
                    engine.select()
                    crashReports.share(next)
                },
                icon = { BrandMark(PhoneIcons.Shield) },
                detail = { Meta("What broke and on which phone; never your chats or name.") },
            )
        }
        UpdateAccountRow(
            state = update,
            onCheckUpdates = onCheckUpdates,
            onAction = onUpdate,
        )
        Spacer(Modifier.height(SikemuxSpace.s4))
        SignOut(
            leaving = leaving,
            signOut = {
                engine.askDeny()
                signOut()
            },
            anyway = {
                engine.askDeny()
                leaving = Leaving.Going
                scope.launch { actions.signOutAnyway() }
            },
        )
        Spacer(Modifier.height(SikemuxSpace.s1))
        ActionButton(
            title = "Delete account…",
            onClick = {
                engine.select()
                onDelete()
            },
            kind = ButtonKind.Text,
        )
        Footer(staff)
    }
    LaunchedEffect(leaving) { if (leaving is Leaving.Unconfirmed) engine.errorReject() }
}

@Composable
private fun Header(profile: AccountProfile) {
    Row(
        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s3),
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s2),
    ) {
        AccountAvatar(name = profile.name, imageUrl = profile.imageUrl, size = 44.dp)
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = profile.name ?: "Your account",
                style = SikemuxTheme.typography.heading,
                color = SikemuxTheme.palette.ink,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Meta(profile.providerName?.let { "Signed in with $it" } ?: "Signed in with email")
        }
    }
}

@Composable
private fun CardRow(
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val shape = RoundedCornerShape(SikemuxRadius.rowPress)
    Column(
        modifier =
            modifier
                .fillMaxWidth()
                .padding(top = SikemuxSpace.s2)
                .clip(shape)
                .background(palette.raised)
                .border(1.dp, palette.border, shape)
                .padding(horizontal = SikemuxSpace.s1, vertical = SikemuxSpace.s0),
    ) { content() }
}

@Composable
private fun PhoneRow(
    phone: ThisPhone?,
    registration: Registration,
    retry: () -> Unit,
) {
    val failed = registration as? Registration.Failed
    CardRow {
        ListRow(
            title = phone?.name ?: "This phone",
            detail = phone?.let { "This phone · ${it.shortKey}" } ?: "This phone",
            mark = { BrandMark(PhoneIcons.Phone, tint = SikemuxTheme.palette.secondary) },
            end = failed?.let { { SikemuxChip(title = "Try again", onClick = retry, busy = it.retrying) } },
            after = failed?.let { { Meta("Not on your account yet: ${it.problem}", danger = true) } },
        )
    }
}

@Composable
private fun UpdateRow(
    update: UpdateState,
    onUpdate: () -> Unit,
) {
    val words =
        when (update) {
            is UpdateState.Available -> "Update to ${update.version}"
            is UpdateState.Downloading -> "Downloading ${update.version}"
            is UpdateState.ReadyToInstall -> "Restart to update"
            else -> return
        }
    CardRow {
        ListRow(
            title = words,
            onClick = onUpdate.takeIf { update !is UpdateState.Downloading },
            mark = { BrandMark(PhoneIcons.Refresh, tint = SikemuxTheme.palette.accent) },
        )
    }
}

@Composable
private fun SignOut(
    leaving: Leaving,
    signOut: () -> Unit,
    anyway: () -> Unit,
) {
    if (leaving !is Leaving.Unconfirmed) {
        ActionButton(
            title = if (leaving == Leaving.Going) "Signing out…" else "Sign out",
            onClick = signOut,
            kind = ButtonKind.Danger,
            busy = leaving == Leaving.Going,
            leadingIcon = { BrandMark(PhoneIcons.LogOut) },
        )
        return
    }
    Meta(leaving.problem, danger = true)
    Meta("This phone stays on your account until removed at app.sikemux.com.")
    Row(horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2), verticalAlignment = Alignment.CenterVertically) {
        ActionButton(title = "Try again", onClick = signOut, kind = ButtonKind.Neutral, modifier = Modifier.weight(1f))
        ActionButton(
            title = "Sign out anyway",
            onClick = anyway,
            kind = ButtonKind.Danger,
            modifier = Modifier.weight(1f),
        )
    }
}

@Composable
private fun Footer(staff: Boolean) {
    val commit = BuildConfig.COMMIT.take(COMMIT_CHARS).ifEmpty { null }
    val words =
        listOfNotNull(
            "Sikemux ${BuildConfig.VERSION_NAME}",
            commit,
            "staff".takeIf { staff },
        ).joinToString(" · ")
    Text(
        text = words,
        style = SikemuxTheme.typography.meta,
        color = SikemuxTheme.palette.tertiary,
        textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(vertical = SikemuxSpace.s2),
    )
}

@Composable
private fun Meta(
    text: String,
    modifier: Modifier = Modifier,
    danger: Boolean = false,
) {
    val palette = SikemuxTheme.palette
    Text(
        text = text,
        style = SikemuxTheme.typography.meta,
        color = if (danger) palette.danger else palette.tertiary,
        modifier = modifier,
    )
}

private const val COMMIT_CHARS = 9

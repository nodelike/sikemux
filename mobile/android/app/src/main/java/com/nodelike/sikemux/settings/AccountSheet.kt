package com.nodelike.sikemux.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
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
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.BuildConfig
import com.nodelike.sikemux.auth.AccountProfile
import com.nodelike.sikemux.auth.Registration
import com.nodelike.sikemux.core.ChatDetailStore
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.InsetActionRow
import com.nodelike.sikemux.design.InsetCard
import com.nodelike.sikemux.design.InsetDivider
import com.nodelike.sikemux.design.InsetSectionLabel
import com.nodelike.sikemux.design.InsetSwitchRow
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SikemuxChip
import com.nodelike.sikemux.design.SikemuxSheet
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.haptics.LocalHaptics
import com.nodelike.sikemux.lock.LockRow
import com.nodelike.sikemux.lock.LockStore
import com.nodelike.sikemux.updates.UpdateAccountRow
import com.nodelike.sikemux.updates.UpdateState
import com.nodelike.sikemux.voice.VoiceSettingsRow
import com.nodelike.sikemux.voice.VoiceStore
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch

private sealed interface Leaving {
    data object Here : Leaving

    data object Going : Leaving

    data class Unconfirmed(
        val problem: String,
    ) : Leaving
}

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
    onPlaybook: (() -> Unit)? = null,
    chatDetail: ChatDetailStore? = null,
    voice: VoiceStore? = null,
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

    SikemuxSheet(
        onDismissRequest = onClose,
        header = {
            AccountProfileHeader(
                profile = profile,
                phone = phone,
                registration = registration,
                onRetryRegistration = actions::retryRegistration,
            )
        },
    ) {
        Column(modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            InsetSectionLabel(text = "Preferences", first = true)
            InsetCard {
                InsetActionRow(
                    title = "Notifications",
                    onClick = {
                        engine.tabSwitch()
                        onNotifications()
                    },
                    icon = { BrandMark(PhoneIcons.Bell, size = 18.dp, tint = SikemuxTheme.palette.secondary) },
                    end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
                )
                if (onPlaybook != null) {
                    InsetDivider()
                    InsetActionRow(
                        title = "Attention and Playbook",
                        onClick = {
                            engine.tabSwitch()
                            onPlaybook()
                        },
                        icon = { BrandMark(PhoneIcons.Settings, size = 18.dp, tint = SikemuxTheme.palette.secondary) },
                        end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
                    )
                }
                InsetDivider()
                LockRow(store = lock)
                if (chatDetail != null) {
                    InsetDivider()
                    ChatDetailRow(store = chatDetail)
                }
                if (voice != null) {
                    InsetDivider()
                    VoiceSettingsRow(voice = voice, onOpen = voice::openSettings)
                }
                InsetDivider()
                InsetSwitchRow(
                    title = "Haptics",
                    checked = hapticsOn,
                    onCheckedChange = { next ->
                        haptics.set(next)
                        if (next) engine.askApprove()
                    },
                    icon = { BrandMark(PhoneIcons.Tap, size = 18.dp, tint = SikemuxTheme.palette.secondary) },
                )
            }

            InsetSectionLabel(text = if (crashReports.offered) "Privacy & Updates" else "Updates")
            InsetCard {
                if (crashReports.offered) {
                    InsetSwitchRow(
                        title = "Send crash reports",
                        checked = sharing,
                        onCheckedChange = { next ->
                            engine.select()
                            crashReports.share(next)
                        },
                        icon = { BrandMark(PhoneIcons.Shield, size = 18.dp, tint = SikemuxTheme.palette.secondary) },
                        detail = { Meta("What broke and on which phone; never your chats or name.") },
                    )
                    InsetDivider()
                }
                UpdateAccountRow(
                    state = update,
                    onCheckUpdates = onCheckUpdates,
                    onAction = onUpdate,
                )
            }

            InsetSectionLabel(text = "Account")
            InsetCard {
                SignOutRow(
                    leaving = leaving,
                    onSignOut = {
                        engine.askDeny()
                        signOut()
                    },
                    onSignOutAnyway = {
                        engine.askDeny()
                        leaving = Leaving.Going
                        scope.launch { actions.signOutAnyway() }
                    },
                )
                InsetDivider()
                InsetActionRow(
                    title = "Delete account…",
                    titleColor = SikemuxTheme.palette.secondary,
                    enabled = leaving != Leaving.Going,
                    onClick = {
                        engine.select()
                        onDelete()
                    },
                    icon = { BrandMark(PhoneIcons.Trash, size = 18.dp, tint = SikemuxTheme.palette.tertiary) },
                    end = { BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary) },
                )
            }

            Footer(staff)
        }
    }
    LaunchedEffect(leaving) { if (leaving is Leaving.Unconfirmed) engine.errorReject() }
}

@Composable
private fun SignOutRow(
    leaving: Leaving,
    onSignOut: () -> Unit,
    onSignOutAnyway: () -> Unit,
) {
    val palette = SikemuxTheme.palette
    val mutedRose = palette.danger.copy(alpha = 0.88f)
    if (leaving !is Leaving.Unconfirmed) {
        val busy = leaving == Leaving.Going
        InsetActionRow(
            title = if (busy) "Signing out…" else "Sign out",
            titleColor = mutedRose,
            enabled = !busy,
            onClick = onSignOut,
            icon = { BrandMark(PhoneIcons.LogOut, size = 18.dp, tint = mutedRose) },
            end =
                if (busy) {
                    {
                        CircularProgressIndicator(
                            color = mutedRose,
                            strokeWidth = 2.dp,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                } else {
                    null
                },
        )
        return
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
        modifier = Modifier.fillMaxWidth().padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        Meta(text = leaving.problem, danger = true)
        Meta(text = "This phone stays on your account until removed at app.sikemux.com.")
        Row(
            horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxWidth(),
        ) {
            SikemuxChip(title = "Try again", onClick = onSignOut)
            SikemuxChip(title = "Sign out anyway", primary = true, onClick = onSignOutAnyway)
        }
    }
}

@Composable
private fun Footer(staff: Boolean) {
    val commit = BuildConfig.COMMIT.take(COMMIT_CHARS).ifEmpty { null }
    val channel =
        BuildConfig.CHANNEL.takeIf {
            it.isNotEmpty() && !BuildConfig.VERSION_NAME.contains(it, ignoreCase = true)
        }
    val words =
        listOfNotNull(
            "Sikemux ${BuildConfig.VERSION_NAME}",
            commit,
            channel,
            "staff".takeIf { staff },
        ).joinToString(" · ")
    Text(
        text = words,
        style = SikemuxTheme.typography.mono(10.5f),
        color = SikemuxTheme.palette.inkFaint,
        textAlign = TextAlign.Center,
        modifier = Modifier.fillMaxWidth().padding(top = 14.dp, bottom = 4.dp),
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
        style = SikemuxTheme.typography.ui(12f),
        color = if (danger) palette.danger else palette.tertiary,
        modifier = modifier,
    )
}

private const val COMMIT_CHARS = 9

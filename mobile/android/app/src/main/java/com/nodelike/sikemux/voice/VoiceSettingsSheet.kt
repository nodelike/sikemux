package com.nodelike.sikemux.voice

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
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

@Composable
fun VoiceSettingsRow(
    voice: VoiceStore,
    onOpen: () -> Unit,
) {
    val state by voice.state.collectAsState()
    val haptics = LocalHaptics.current
    InsetActionRow(
        title = "Voice",
        onClick = {
            haptics.tabSwitch()
            onOpen()
        },
        icon = { BrandMark(PhoneIcons.Mic, size = 18.dp, tint = SikemuxTheme.palette.secondary) },
        end = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = state.config.engine.title,
                    style = SikemuxTheme.typography.ui(13f),
                    color = SikemuxTheme.palette.tertiary,
                )
                BrandMark(PhoneIcons.Chevron, size = 14.dp, tint = SikemuxTheme.palette.tertiary)
            }
        },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VoiceSettingsSheet(
    voice: VoiceStore,
    onClose: () -> Unit,
) {
    val state by voice.state.collectAsState()
    val config = state.config
    val haptics = LocalHaptics.current
    val palette = SikemuxTheme.palette

    SikemuxSheet(
        onDismissRequest = onClose,
        header = {
            Text(
                text = "Voice",
                style = SikemuxTheme.typography.ui(17f),
                color = palette.ink,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 14.dp),
            )
        },
    ) {
        Column(modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            if (!state.coreVoiceSupported) {
                Text(
                    text = "Connected host does not yet support unified voice sync. Preferences are saved locally.",
                    style = SikemuxTheme.typography.ui(12.5f),
                    color = palette.warn,
                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 8.dp),
                )
            }

            InsetSectionLabel(text = "Speech engine", first = true)
            InsetCard {
                VoiceEngineChoice.entries.forEachIndexed { idx, choice ->
                    if (idx > 0) InsetDivider()
                    InsetActionRow(
                        title = choice.title,
                        detail = {
                            Text(
                                text = choice.detail,
                                style = SikemuxTheme.typography.ui(12f),
                                color = palette.tertiary,
                            )
                        },
                        onClick = {
                            haptics.select()
                            voice.updateConfig { it.copy(engine = choice) }
                        },
                        end =
                            if (config.engine == choice) {
                                { BrandMark(PhoneIcons.Check, size = 16.dp, tint = palette.accent) }
                            } else {
                                null
                            },
                    )
                }
            }

            InsetSectionLabel(text = "Live voice call")
            InsetCard {
                Column(
                    verticalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                    modifier =
                        Modifier
                            .fillMaxWidth()
                            .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
                ) {
                    Text(
                        text = "Speaking voice",
                        style = SikemuxTheme.typography.ui(14f),
                        color = palette.ink,
                    )
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(SikemuxSpace.s2),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        VoiceSpeakingStyle.entries.forEach { style ->
                            SikemuxChip(
                                title = style.title,
                                primary = config.speakingVoice == style,
                                onClick = {
                                    haptics.select()
                                    voice.updateConfig { it.copy(speakingVoice = style) }
                                },
                            )
                        }
                    }
                }
                InsetDivider()
                InsetActionRow(
                    title = "Default agent",
                    onClick = {},
                    enabled = false,
                    end = {
                        Text(
                            text = config.defaultAgent,
                            style = SikemuxTheme.typography.mono(12.5f),
                            color = palette.secondary,
                        )
                    },
                )
            }

            InsetSectionLabel(text = "Behavior")
            InsetCard {
                InsetSwitchRow(
                    title = "Clean up dictation",
                    checked = config.cleanupDictation,
                    onCheckedChange = { next ->
                        haptics.select()
                        voice.updateConfig { it.copy(cleanupDictation = next) }
                    },
                    detail = {
                        Text(
                            text = "Remove filler words and fix punctuation before inserting.",
                            style = SikemuxTheme.typography.ui(12f),
                            color = palette.tertiary,
                        )
                    },
                )
                InsetDivider()
                InsetSwitchRow(
                    title = "Live captions",
                    checked = config.liveCaptions,
                    onCheckedChange = { next ->
                        haptics.select()
                        voice.updateConfig { it.copy(liveCaptions = next) }
                    },
                )
                InsetDivider()
                InsetSwitchRow(
                    title = "Save calls to chat",
                    checked = config.saveCallsToChat,
                    onCheckedChange = { next ->
                        haptics.select()
                        voice.updateConfig { it.copy(saveCallsToChat = next) }
                    },
                )
            }
        }
    }
}

package com.nodelike.sikemux.settings

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.nodelike.sikemux.core.CHAT_DETAIL_CHOICES
import com.nodelike.sikemux.core.ChatDetailStore
import com.nodelike.sikemux.core.caption
import com.nodelike.sikemux.core.label
import com.nodelike.sikemux.design.BrandMark
import com.nodelike.sikemux.design.PhoneIcons
import com.nodelike.sikemux.design.SegmentedTrack
import com.nodelike.sikemux.design.SikemuxSpace
import com.nodelike.sikemux.design.SikemuxTheme
import com.nodelike.sikemux.design.TrackOption
import com.nodelike.sikemux.design.TrackOptions
import com.nodelike.sikemux.haptics.LocalHaptics

@Composable
fun ChatDetailRow(
    store: ChatDetailStore,
    modifier: Modifier = Modifier,
) {
    val palette = SikemuxTheme.palette
    val typography = SikemuxTheme.typography
    val haptics = LocalHaptics.current
    val current by store.detail.collectAsState()
    val options =
        remember {
            TrackOptions(CHAT_DETAIL_CHOICES.map { TrackOption(value = it, label = it.label()) })
        }

    Column(
        verticalArrangement = Arrangement.spacedBy(8.dp),
        modifier =
            modifier
                .fillMaxWidth()
                .padding(horizontal = SikemuxSpace.s3h, vertical = SikemuxSpace.s3),
    ) {
        Row(
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            BrandMark(vector = PhoneIcons.Text, size = 18.dp, tint = palette.secondary)
            Text(
                text = "Chat detail",
                style = typography.ui(15f, FontWeight.Medium),
                color = palette.ink,
            )
        }
        SegmentedTrack(
            options = options,
            selectedValue = current,
            onSelect = { picked ->
                if (picked != current) {
                    haptics.select()
                    store.set(picked)
                }
            },
        )
        Text(
            text = current.caption(),
            style = typography.ui(12f),
            color = palette.tertiary,
        )
    }
}

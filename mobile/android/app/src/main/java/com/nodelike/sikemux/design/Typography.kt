package com.nodelike.sikemux.design

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import com.nodelike.sikemux.R

val FigtreeFamily =
    FontFamily(
        Font(R.font.figtree_regular, FontWeight.Normal, FontStyle.Normal),
        Font(R.font.figtree_italic, FontWeight.Normal, FontStyle.Italic),
        Font(R.font.figtree_medium, FontWeight.Medium, FontStyle.Normal),
        Font(R.font.figtree_semibold, FontWeight.SemiBold, FontStyle.Normal),
    )

val JetBrainsMonoFamily =
    FontFamily(
        Font(R.font.jetbrains_mono_regular, FontWeight.Normal, FontStyle.Normal),
    )

@Immutable
data class SikemuxTypography(
    val title: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.SemiBold,
            fontSize = 24.sp,
            lineHeight = 30.sp,
            letterSpacing = (-0.7).sp,
        ),
    val heading: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.SemiBold,
            fontSize = 17.sp,
            lineHeight = 22.sp,
            letterSpacing = (-0.35).sp,
        ),
    val body: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Normal,
            fontSize = 15.sp,
            lineHeight = 22.sp,
        ),
    val row: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Medium,
            fontSize = 15.5.sp,
            lineHeight = 20.sp,
            letterSpacing = (-0.15).sp,
        ),
    val rowCompact: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Medium,
            fontSize = 14.5.sp,
            lineHeight = 19.sp,
            letterSpacing = (-0.15).sp,
        ),
    val meta: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Normal,
            fontSize = 13.sp,
            lineHeight = 18.sp,
        ),
    val label: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.SemiBold,
            fontSize = 13.sp,
            lineHeight = 18.sp,
        ),
    val section: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Medium,
            fontSize = 11.sp,
            lineHeight = 14.sp,
            letterSpacing = 1.76.sp,
        ),
    val chip: TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Medium,
            fontSize = 13.5.sp,
            lineHeight = 17.sp,
        ),
    val mono: TextStyle =
        TextStyle(
            fontFamily = JetBrainsMonoFamily,
            fontWeight = FontWeight.Normal,
            fontSize = 12.sp,
            lineHeight = 17.sp,
        ),
) {
    fun ui(
        sizeSp: Float,
        weight: FontWeight = FontWeight.Normal,
    ): TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = weight,
            fontSize = sizeSp.sp,
        )

    fun italic(sizeSp: Float): TextStyle =
        TextStyle(
            fontFamily = FigtreeFamily,
            fontWeight = FontWeight.Normal,
            fontStyle = FontStyle.Italic,
            fontSize = sizeSp.sp,
        )

    fun mono(sizeSp: Float): TextStyle =
        TextStyle(
            fontFamily = JetBrainsMonoFamily,
            fontWeight = FontWeight.Normal,
            fontSize = sizeSp.sp,
        )

    companion object {
        val Default = SikemuxTypography()
    }
}

val LocalSikemuxTypography = staticCompositionLocalOf { SikemuxTypography.Default }

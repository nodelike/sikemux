package com.nodelike.sikemux.dictate

import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.widget.RemoteViews
import com.nodelike.sikemux.R
import com.nodelike.sikemux.voice.DictationTargetPrefs

/** One tap on the home screen to start talking: the microphone alone in one cell. */
open class MicWidget : AppWidgetProvider() {
    protected open val layout = R.layout.sikemux_mic_widget

    override fun onUpdate(
        context: Context,
        manager: AppWidgetManager,
        ids: IntArray,
    ) = ids.forEach { manager.updateAppWidget(it, draw(context)) }

    protected open fun draw(context: Context): RemoteViews =
        RemoteViews(context.packageName, layout).apply {
            setOnClickPendingIntent(R.id.mic_root, dictatePendingIntent(context, SOURCE_WIDGET))
        }
}

/** The same tap in two cells, naming where the words will go. */
class WideMicWidget : MicWidget() {
    override val layout = R.layout.sikemux_mic_widget_wide

    override fun draw(context: Context): RemoteViews =
        super.draw(context).apply {
            val pinned = DictationTargetPrefs(context).getPinnedProject()
            setTextViewText(R.id.mic_target, pinned?.projectName ?: context.getString(R.string.sikemux_mic_chief))
        }

    companion object {
        fun redraw(context: Context) {
            val manager = AppWidgetManager.getInstance(context) ?: return
            val ids = manager.getAppWidgetIds(ComponentName(context, WideMicWidget::class.java))
            if (ids.isNotEmpty()) WideMicWidget().onUpdate(context, manager, ids)
        }
    }
}

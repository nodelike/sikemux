package com.nodelike.sikemux.core

import android.content.Context
import android.content.Intent

private const val MAIN_ACTIVITY = "com.nodelike.sikemux.app.MainActivity"

/** Opens the app where it was left. The launcher's own intent may name the Sikemux Mic icon instead. */
fun openAppIntent(context: Context): Intent =
    Intent(Intent.ACTION_MAIN)
        .setClassName(context, MAIN_ACTIVITY)
        .addCategory(Intent.CATEGORY_LAUNCHER)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

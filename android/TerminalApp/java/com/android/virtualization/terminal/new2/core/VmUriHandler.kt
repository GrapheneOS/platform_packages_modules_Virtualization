/*
 * Copyright 2026 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

package com.android.virtualization.terminal.new2.core

import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.net.Uri
import android.util.Log
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/** Handles URI requests (e.g. opening URLs in an Android browser) from the Guest VM. */
class VmUriHandler private constructor(private val context: Context) {

    private val sharedPref: SharedPreferences =
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private val _autoForwardUrls =
        MutableStateFlow(sharedPref.getBoolean(KEY_AUTO_FORWARD_URLS, false))
    val autoForwardUrls: StateFlow<Boolean> = _autoForwardUrls.asStateFlow()

    private val sharedPrefListener = SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
        if (key == KEY_AUTO_FORWARD_URLS) {
            _autoForwardUrls.value = sharedPref.getBoolean(KEY_AUTO_FORWARD_URLS, false)
        }
    }

    init {
        sharedPref.registerOnSharedPreferenceChangeListener(sharedPrefListener)
    }

    fun setAutoForwardUrls(enabled: Boolean) {
        sharedPref.edit().putBoolean(KEY_AUTO_FORWARD_URLS, enabled).apply()
        _autoForwardUrls.value = enabled
    }

    /** Opens the given URL in an Android activity. */
    fun openUrl(url: String): Boolean {
        Log.i(TAG, "Opening URL forwarding request")
        return try {
            val uri = Uri.parse(url)
            val scheme = uri.scheme?.lowercase()
            if (scheme != SCHEME_HTTP && scheme != SCHEME_HTTPS) {
                Log.e(TAG, "Blocked non-web URI scheme")
                return false
            }
            val intent = Intent(Intent.ACTION_VIEW, uri)
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(intent)
            true
        } catch (e: Exception) {
            Log.e(TAG, "Failed to open URL forwarding intent: ${e.javaClass.simpleName}")
            false
        }
    }

    companion object {
        private const val TAG = "VmUriHandler"
        const val PREFS_NAME = "terminal_settings"
        const val KEY_AUTO_FORWARD_URLS = "auto_forward_urls"
        private const val SCHEME_HTTP = "http"
        private const val SCHEME_HTTPS = "https"

        @Volatile private var instance: VmUriHandler? = null

        fun getInstance(context: Context): VmUriHandler =
            instance
                ?: synchronized(this) {
                    instance ?: VmUriHandler(context.applicationContext).also { instance = it }
                }
    }
}

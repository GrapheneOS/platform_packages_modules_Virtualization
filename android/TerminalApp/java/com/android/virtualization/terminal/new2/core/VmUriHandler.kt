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
import android.net.Uri
import android.util.Log
import com.android.system.virtualmachine.flags.Flags

/** Handles URI requests (e.g. opening URLs in an Android browser) from the Guest VM. */
class VmUriHandler(private val context: Context) {

    /** Opens the given URL in an Android activity. */
    fun openUrl(url: String) {
        if (!Flags.forwardGuestUris()) {
            Log.d(TAG, "Forwarding guest URIs is not enabled.")
            return
        }

        Log.i(TAG, "Opening URL: $url")
        try {
            val uri = Uri.parse(url)
            if (uri.scheme != "http" && uri.scheme != "https") {
                Log.e(TAG, "Blocked non-web URI scheme: ${uri.scheme}")
                return
            }
            val intent = Intent(Intent.ACTION_VIEW, uri)
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            context.startActivity(intent)
        } catch (e: Exception) {
            Log.e(TAG, "Failed to open URL: $url", e)
        }
    }

    companion object {
        private const val TAG = "VmUriHandler"
    }
}

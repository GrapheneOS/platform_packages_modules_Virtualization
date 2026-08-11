/*
 * Copyright (C) 2026 The Android Open Source Project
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

package com.android.virtualization.terminal

import android.content.Context
import android.content.Intent
import android.database.ContentObserver
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Log

/**
 * Status of the Terminal Linux VM.
 *
 * @property isInstalled Whether the Linux guest VM image is installed on the device.
 * @property isRunning Whether the Linux guest VM is currently running.
 */
data class LinuxVmStatus(val isInstalled: Boolean, val isRunning: Boolean)

/** Listener interface for receiving Linux VM status updates. */
fun interface LinuxVmStatusListener {
    /** Called when the Linux VM status changes or initially upon registration. */
    fun onStatusChanged(status: LinuxVmStatus)
}

/**
 * Manager interface for interacting with the Android Linux Terminal VM.
 *
 * Encapsulates the underlying Intent, ContentProvider, and deep-link protocol, allowing callers to
 * execute commands and manage VM state via high-level APIs.
 */
interface LinuxVmManager {

    /**
     * Executes the specified shell [command] in the Linux VM.
     *
     * @param command The shell command to run in the Linux VM. Must not be blank.
     * @throws IllegalArgumentException If [command] is empty or blank.
     */
    fun runCommand(command: String)

    /**
     * Executes tokenized [command] arguments safely in the Linux VM.
     *
     * Individual arguments are safely escaped to prevent shell injection.
     *
     * @param command The tokenized command and arguments to run in the Linux VM. Must not be empty.
     * @throws IllegalArgumentException If [command] is empty.
     */
    fun runCommand(command: List<String>)

    /**
     * Executes tokenized [command] arguments safely in the Linux VM.
     *
     * Individual arguments are safely escaped to prevent shell injection.
     *
     * @param command The tokenized command and arguments to run in the Linux VM. Must not be empty.
     * @throws IllegalArgumentException If [command] is empty.
     */
    fun runCommand(vararg command: String) {
        runCommand(command.toList())
    }

    /**
     * Queries the current status of the Linux VM.
     *
     * @return [LinuxVmStatus] or null if query fails.
     */
    fun getStatus(): LinuxVmStatus?

    /**
     * Registers a listener to observe Linux VM status changes in real-time.
     *
     * Immediately delivers the current status to the [listener], and notifies whenever the status
     * changes (e.g. installation state changes or VM starts/stops).
     *
     * @param listener Callback listener to receive status updates.
     * @return [AutoCloseable] handle to unregister the listener.
     */
    fun registerStatusListener(listener: LinuxVmStatusListener): AutoCloseable

    companion object {
        internal const val TAG: String = "LinuxVmManager"
        const val PACKAGE_NAME: String = "com.android.virtualization.terminal"
        const val SCHEME: String = "android-terminal"
        const val HOST_START: String = "start"
        const val PARAM_CMD: String = "cmd"

        const val PROVIDER_AUTHORITY: String = "com.android.virtualization.terminal.provider"
        const val PATH_VM_STATUS: String = "vm_status"
        const val METHOD_GET_VM_STATUS: String = "getVmStatus"
        const val KEY_IS_INSTALLED: String = "is_installed"
        const val KEY_IS_RUNNING: String = "is_running"
        const val PERMISSION_MANAGE_TERMINAL: String =
            "com.android.virtualization.terminal.permission.MANAGE_TERMINAL"

        val STATUS_URI: Uri = Uri.parse("content://$PROVIDER_AUTHORITY/$PATH_VM_STATUS")

        /**
         * Returns an instance of [LinuxVmManager] tied to the provided [context].
         *
         * @param context Context used to interact with the Terminal app and ContentProvider.
         * @return [LinuxVmManager] instance.
         */
        @JvmStatic
        fun getInstance(context: Context): LinuxVmManager =
            LinuxVmManagerImpl(context.applicationContext)
    }
}

internal class LinuxVmManagerImpl(private val context: Context) : LinuxVmManager {

    override fun runCommand(command: String) {
        require(command.isNotBlank()) { "Command must not be blank." }

        val intent = createCommandIntent(command)
        context.startActivity(intent)
    }

    override fun runCommand(command: List<String>) {
        require(command.isNotEmpty()) { "Command list must not be empty." }

        val escapedCommand = command.joinToString(" ") { escapeShellArg(it) }
        runCommand(escapedCommand)
    }

    override fun getStatus(): LinuxVmStatus? {
        return try {
            val bundle =
                context.contentResolver.call(
                    LinuxVmManager.PROVIDER_AUTHORITY,
                    LinuxVmManager.METHOD_GET_VM_STATUS,
                    null,
                    null,
                )
            if (bundle != null) {
                LinuxVmStatus(
                    isInstalled = bundle.getBoolean(LinuxVmManager.KEY_IS_INSTALLED, false),
                    isRunning = bundle.getBoolean(LinuxVmManager.KEY_IS_RUNNING, false),
                )
            } else {
                null
            }
        } catch (e: Exception) {
            Log.w(LinuxVmManager.TAG, "Failed to query Linux VM status", e)
            null
        }
    }

    override fun registerStatusListener(listener: LinuxVmStatusListener): AutoCloseable {
        val observer =
            object : ContentObserver(Handler(Looper.getMainLooper())) {
                override fun onChange(selfChange: Boolean) {
                    getStatus()?.let { listener.onStatusChanged(it) }
                }
            }

        context.contentResolver.registerContentObserver(LinuxVmManager.STATUS_URI, false, observer)

        // Deliver initial status immediately if available
        getStatus()?.let { listener.onStatusChanged(it) }

        return AutoCloseable { context.contentResolver.unregisterContentObserver(observer) }
    }

    private fun createCommandIntent(command: String): Intent {
        val uri =
            Uri.Builder()
                .scheme(LinuxVmManager.SCHEME)
                .authority(LinuxVmManager.HOST_START)
                .appendQueryParameter(LinuxVmManager.PARAM_CMD, command)
                .build()

        return Intent(Intent.ACTION_VIEW, uri).apply {
            setPackage(LinuxVmManager.PACKAGE_NAME)
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
    }

    private fun escapeShellArg(arg: String): String {
        return "'" + arg.replace("'", "'\\''") + "'"
    }
}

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

import android.app.Activity
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.database.ContentObserver
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log

/**
 * Status of the Terminal Linux VM.
 *
 * @property isInstalled Whether the Linux guest VM image is installed on the device.
 * @property isRunning Whether the Linux guest VM is currently running.
 * @property isInstalling Whether the Linux guest VM is currently installing or upgrading.
 * @property isForeground Whether the Terminal App is currently visible in the foreground.
 */
data class LinuxVmStatus(
    val isInstalled: Boolean,
    val isRunning: Boolean,
    val isInstalling: Boolean,
    val isForeground: Boolean,
)

/** Listener interface for receiving Linux VM status updates. */
fun interface LinuxVmStatusListener {
    /** Called when the Linux VM status changes or initially upon registration. */
    fun onStatusChanged(status: LinuxVmStatus)
}

/**
 * Manager interface for interacting with the Android Linux Terminal VM.
 *
 * Encapsulates the underlying Intent protocol, allowing callers to execute commands and manage VM
 * state via high-level APIs.
 */
interface LinuxVmManager {

    /**
     * Executes the specified shell [command] in the Linux VM from an [Activity] for result.
     *
     * @param activity The calling Activity.
     * @param command The shell command to run in the Linux VM. Must not be blank.
     * @param background Whether to send the terminal app to the background once launched.
     * @param requestCode The request code for [Activity.startActivityForResult]. Defaults to 0.
     * @throws IllegalArgumentException If [command] is empty or blank.
     */
    fun runCommand(
        activity: Activity,
        command: String,
        background: Boolean = false,
        requestCode: Int = 0,
    )

    /**
     * Executes tokenized [command] arguments safely in the Linux VM from an [Activity] for result.
     *
     * Individual arguments are safely escaped to prevent shell injection.
     *
     * @param activity The calling Activity.
     * @param command The tokenized command and arguments to run in the Linux VM. Must not be empty.
     * @param background Whether to send the terminal app to the background once launched.
     * @param requestCode The request code for [Activity.startActivityForResult]. Defaults to 0.
     * @throws IllegalArgumentException If [command] is empty.
     */
    fun runCommand(
        activity: Activity,
        command: List<String>,
        background: Boolean = false,
        requestCode: Int = 0,
    )

    /**
     * Executes tokenized [command] arguments safely in the Linux VM from an [Activity] for result.
     *
     * Individual arguments are safely escaped to prevent shell injection.
     *
     * @param activity The calling Activity.
     * @param command The tokenized command and arguments to run in the Linux VM. Must not be empty.
     * @param background Whether to send the terminal app to the background once launched.
     * @param requestCode The request code for [Activity.startActivityForResult]. Defaults to 0.
     * @throws IllegalArgumentException If [command] is empty.
     */
    fun runCommand(
        activity: Activity,
        vararg command: String,
        background: Boolean = false,
        requestCode: Int = 0,
    ) {
        runCommand(activity, command.toList(), background, requestCode)
    }

    /**
     * Requests to share the directory pointed to by the given [uri] with the Terminal Linux VM from
     * an [Activity] for result.
     *
     * The [uri] must have the `content` scheme (typically obtained from
     * [Intent.ACTION_OPEN_DOCUMENT_TREE]). The calling activity's `onActivityResult` will receive
     * [Activity.RESULT_OK] if the folder was successfully shared, or [Activity.RESULT_CANCELED] if
     * the request was dismissed or rejected.
     *
     * @param activity The calling Activity.
     * @param uri The content URI of the directory to share. Must have a `content` scheme.
     * @param requestCode The request code for [Activity.startActivityForResult]. Defaults to 0.
     * @throws IllegalArgumentException If [uri] has a scheme other than `content`.
     */
    fun shareDirectory(activity: Activity, uri: Uri, requestCode: Int = 0)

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

    /**
     * Checks whether automatic port forwarding for all ports is enabled in Terminal settings.
     *
     * @return true if auto port forwarding is enabled, false otherwise.
     */
    fun isAutoPortForwardEnabled(): Boolean

    /**
     * Enables or disables automatic port forwarding for all ports in Terminal settings. Requires
     * the [PERMISSION_MANAGE_TERMINAL] permission.
     *
     * @param enabled Whether to enable or disable automatic port forwarding.
     * @return true if the setting was successfully updated, false otherwise.
     */
    fun setAutoPortForwardEnabled(enabled: Boolean): Boolean

    /**
     * Copies a file from the host [sourceUri] to [relativeDestinationPath] in the Linux VM, then
     * executes the specified [command] in a new terminal tab.
     *
     * This is an asynchronous operation that launches [TerminalIntentActivity] to request user
     * confirmation, auto-installs the VM if needed, boots the VM if stopped, copies the file via
     * SFTP, and opens a new terminal tab.
     *
     * @param activity The calling Activity (must be started for result if result is expected).
     * @param sourceUri The host content or file URI to copy from (must be readable by the caller).
     * @param relativeDestinationPath The guest destination path relative to `/home/droid/` (e.g.
     *   `"script.py"`).
     * @param command The tokenized command to execute after copying (must not be empty, e.g.
     *   `listOf("python3", "script.py")`).
     * @param requestCode The request code for [Activity.startActivityForResult]. Defaults to 0.
     * @throws IllegalArgumentException If [relativeDestinationPath] is invalid (starts/ends with
     *   `'/'`, blank) or [command] is empty.
     */
    fun runCommand(
        activity: Activity,
        sourceUri: Uri,
        relativeDestinationPath: String,
        command: List<String>,
        background: Boolean = false,
        requestCode: Int = 0,
    )

    companion object {
        internal const val TAG: String = "LinuxVmManager"
        const val PACKAGE_NAME: String = "com.android.virtualization.terminal"
        const val ACTION_SHARE_DIRECTORY: String =
            "com.android.virtualization.terminal.action.SHARE_DIRECTORY"
        const val SCHEME: String = "android-terminal"
        const val SCHEME_CONTENT: String = "content"
        const val HOST_START: String = "start"
        const val PARAM_CMD: String = "cmd"
        const val PARAM_BACKGROUND: String = "background"
        const val PARAM_DEST_PATH: String = "dest_path"

        const val PROVIDER_AUTHORITY: String = "com.android.virtualization.terminal.provider"
        const val PATH_VM_STATUS: String = "vm_status"
        const val METHOD_GET_VM_STATUS: String = "getVmStatus"
        const val METHOD_IS_AUTO_PORT_FORWARD_ENABLED: String = "isAutoPortForwardEnabled"
        const val METHOD_SET_AUTO_PORT_FORWARD_ENABLED: String = "setAutoPortForwardEnabled"
        const val KEY_IS_INSTALLED: String = "is_installed"
        const val KEY_IS_RUNNING: String = "is_running"
        const val KEY_IS_INSTALLING: String = "is_installing"
        const val KEY_IS_FOREGROUND: String = "is_foreground"
        const val KEY_IS_AUTO_PORT_FORWARD_ENABLED: String = "is_auto_port_forward_enabled"
        const val KEY_RESULT: String = "result"
        const val KEY_ERROR_MESSAGE: String = "error_message"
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

    override fun runCommand(
        activity: Activity,
        command: String,
        background: Boolean,
        requestCode: Int,
    ) {
        val intent = createCommandIntent(command, background)
        activity.startActivityForResult(intent, requestCode)
    }

    override fun runCommand(
        activity: Activity,
        command: List<String>,
        background: Boolean,
        requestCode: Int,
    ) {
        val escapedCommand = command.joinToString(" ") { escapeShellArg(it) }
        runCommand(activity, escapedCommand, background, requestCode)
    }

    override fun shareDirectory(activity: Activity, uri: Uri, requestCode: Int) {
        val intent = createShareDirectoryIntent(uri)
        activity.startActivityForResult(intent, requestCode)
    }

    override fun runCommand(
        activity: Activity,
        sourceUri: Uri,
        relativeDestinationPath: String,
        command: List<String>,
        background: Boolean,
        requestCode: Int,
    ) {
        // Validate destination path up front so errors are thrown in the caller's process.
        GuestPathSanitizer.sanitize(relativeDestinationPath)

        val intent =
            createCommandIntent(
                command = command,
                background = background,
                relativeDestinationPath = relativeDestinationPath,
                sourceUri = sourceUri,
            )
        activity.startActivityForResult(intent, requestCode)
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
                    isInstalling = bundle.getBoolean(LinuxVmManager.KEY_IS_INSTALLING, false),
                    isForeground = bundle.getBoolean(LinuxVmManager.KEY_IS_FOREGROUND, false),
                )
            } else {
                Log.w(LinuxVmManager.TAG, "Failed to query Linux VM status: null bundle returned")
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

    override fun isAutoPortForwardEnabled(): Boolean {
        return try {
            val bundle =
                context.contentResolver.call(
                    LinuxVmManager.PROVIDER_AUTHORITY,
                    LinuxVmManager.METHOD_IS_AUTO_PORT_FORWARD_ENABLED,
                    null,
                    null,
                )
            if (bundle == null) {
                Log.w(
                    LinuxVmManager.TAG,
                    "Failed to check auto port forward status: null bundle returned",
                )
            }
            bundle?.getBoolean(LinuxVmManager.KEY_IS_AUTO_PORT_FORWARD_ENABLED, false) ?: false
        } catch (e: Exception) {
            Log.w(LinuxVmManager.TAG, "Failed to check auto port forward status", e)
            false
        }
    }

    override fun setAutoPortForwardEnabled(enabled: Boolean): Boolean {
        return try {
            val extras =
                Bundle().apply {
                    putBoolean(LinuxVmManager.KEY_IS_AUTO_PORT_FORWARD_ENABLED, enabled)
                }
            val bundle =
                context.contentResolver.call(
                    LinuxVmManager.PROVIDER_AUTHORITY,
                    LinuxVmManager.METHOD_SET_AUTO_PORT_FORWARD_ENABLED,
                    null,
                    extras,
                )
            if (bundle == null) {
                Log.w(
                    LinuxVmManager.TAG,
                    "Failed to set auto port forward status: null bundle returned",
                )
            }
            bundle?.getBoolean(LinuxVmManager.KEY_RESULT, false) ?: false
        } catch (e: Exception) {
            Log.w(LinuxVmManager.TAG, "Failed to set auto port forward status", e)
            false
        }
    }

    private fun createCommandIntent(
        command: String,
        background: Boolean = false,
        relativeDestinationPath: String? = null,
        sourceUri: Uri? = null,
    ): Intent {
        require(command.isNotBlank()) { "Command must not be blank." }
        require(!StringUtils.containsControlChars(command)) {
            "Command must not contain newlines or control characters."
        }

        val uri =
            Uri.Builder()
                .scheme(LinuxVmManager.SCHEME)
                .authority(LinuxVmManager.HOST_START)
                .appendQueryParameter(LinuxVmManager.PARAM_CMD, command)
                .apply {
                    relativeDestinationPath?.let {
                        appendQueryParameter(LinuxVmManager.PARAM_DEST_PATH, it)
                    }
                }
                .appendQueryParameter(LinuxVmManager.PARAM_BACKGROUND, background.toString())
                .build()

        return Intent(Intent.ACTION_VIEW, uri).apply {
            setPackage(LinuxVmManager.PACKAGE_NAME)
            sourceUri?.let {
                clipData = ClipData.newRawUri("sourceUri", it)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }
    }

    private fun createCommandIntent(
        command: List<String>,
        background: Boolean = false,
        relativeDestinationPath: String? = null,
        sourceUri: Uri? = null,
    ): Intent {
        require(command.isNotEmpty()) { "Command list must not be empty." }

        val escapedCommand = command.joinToString(" ") { escapeShellArg(it) }
        return createCommandIntent(escapedCommand, background, relativeDestinationPath, sourceUri)
    }

    private fun escapeShellArg(arg: String): String {
        return "'" + arg.replace("'", "'\\''") + "'"
    }

    private fun createShareDirectoryIntent(uri: Uri): Intent {
        require(uri.scheme == LinuxVmManager.SCHEME_CONTENT) {
            "URI scheme must be '${LinuxVmManager.SCHEME_CONTENT}', but was '${uri.scheme}'."
        }

        return Intent(LinuxVmManager.ACTION_SHARE_DIRECTORY, uri).apply {
            setPackage(LinuxVmManager.PACKAGE_NAME)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            addFlags(Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
    }
}

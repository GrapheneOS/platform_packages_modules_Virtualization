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
import android.net.Uri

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

    companion object {
        const val PACKAGE_NAME: String = "com.android.virtualization.terminal"
        const val SCHEME: String = "android-terminal"
        const val HOST_START: String = "start"
        const val PARAM_CMD: String = "cmd"

        /**
         * Returns an instance of [LinuxVmManager].
         *
         * @param context The Android context.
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

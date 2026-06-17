/*
 * Copyright (C) 2025 The Android Open Source Project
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

import android.annotation.RequiresNoPermission
import android.content.Context
import android.system.Os
import android.system.OsConstants
import android.system.VmSocketAddress
import android.system.virtualizationcommon.IGuestAgent
import android.util.Log
import com.android.virtualization.debian.aidl.IDebianService
import com.android.virtualization.terminal.ClipboardController
import com.android.virtualization.terminal.DebianService
import com.android.virtualization.terminal.DebianServiceBase
import com.android.virtualization.terminal.PortsStateManager
import com.android.virtualization.terminal.StorageBalloonWorker
import java.io.FileOutputStream
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

data class OpenPort(val port: Int, val name: String, val isForwarded: Boolean) {
    fun isSaved() = name.isEmpty() || port == -1
}

/**
 * Manages guest agent connections, port forwarding, and clipboard syncing.
 *
 * <p>Architectural note:
 * <ul>
 * <li>Single threaded event loop instead of locking/mutexes, inherited from VmController.
 * <li>Blocking IPC calls or disk I/O are offloaded to an IO dispatcher to prevent blocking the
 *   control thread.
 * </ul>
 */
class GuestAgentController(
    private val context: Context,
    private val aidlGuestAgent: Boolean,
    private val scope: CoroutineScope,
) {
    private var debianService: DebianServiceBase? = null
    private var clipboardController: ClipboardController? = null
    private val portsStateManager = PortsStateManager.getInstance(context)

    private val _ports = MutableStateFlow<List<OpenPort>>(emptyList())
    val ports: StateFlow<List<OpenPort>> = _ports.asStateFlow()

    private val portsListener =
        object : PortsStateManager.Listener {
            override fun onPortsStateUpdated(oldActivePorts: Set<Int>, newActivePorts: Set<Int>) {
                updatePortsState()
            }
        }

    suspend fun start(cid: Int, guestAgent: IGuestAgent, service: IDebianService) {
        Log.d(TAG, "Starting guest agent controller with AIDL")

        if (!aidlGuestAgent) {
            Log.w(TAG, "Ignoring AIDL setup. soong generated CIDATA is required")
            return
        }
        if (debianService != null) {
            Log.w(TAG, "GuestAgentController is started again. It might had been crashed.")
            stop()
        }
        debianService =
            DebianService(context, scope, cid, guestAgent, service).also {
                it.startStreamingLogs("journald")
                it.startStreamingLogs("syslog")
                it.startStreamingLogs("dmesg")
                StorageBalloonWorker.start(context, it)
                startSftpServer(it, cid)
            }

        clipboardController = ClipboardController(context, service)
        portsStateManager.registerListener(portsListener)
        updatePortsState()
    }

    fun stop() {
        clearTransientAppPorts()
        portsStateManager.unregisterListener(portsListener)
        clipboardController?.onDestroy()
        clipboardController = null
        val service = debianService
        debianService = null
        service?.let { it.stop() }
    }

    fun clearTransientAppPorts() {
        portsStateManager.clearTransientAppPorts()
    }

    suspend fun pullClipboardFromGuest() {
        clipboardController?.let { withContext(Dispatchers.IO) { it.pullFromGuest() } }
    }

    suspend fun pushClipboardToGuest() {
        clipboardController?.let { withContext(Dispatchers.IO) { it.pushToGuestIfNeeded() } }
    }

    suspend fun shutdownVm() {
        debianService?.let { withContext(Dispatchers.IO) { it.shutdownDebian() } }
    }

    fun enablePortForwarding(port: Int, enable: Boolean) {
        portsStateManager.updateEnabledPort(port, enable)
    }

    fun enableTransientAppPorts(comm: String, ports: IntArray?) {
        portsStateManager.enableTransientAppPorts(comm, ports)
    }

    fun enablePersistedApp(comm: String): Int {
        return portsStateManager.enablePersistedApp(comm)
    }

    fun updateEnabledApp(comm: String, enabled: Boolean) {
        portsStateManager.updateEnabledApp(comm, enabled)
    }

    private fun updatePortsState() {
        val activePorts = portsStateManager.getActivePorts()
        val enabledPorts = portsStateManager.getEnabledPorts()
        val enabledApps = portsStateManager.getEnabledApps()
        val openPorts =
            activePorts
                .mapNotNull { port ->
                    portsStateManager.getActivePortInfo(port)?.let {
                        OpenPort(
                            it.port,
                            it.comm,
                            portsStateManager.isPortAllowed(it.port, it.comm),
                        )
                    }
                }
                .toMutableList()
        val savedPorts = enabledPorts.subtract(activePorts)
        for (port in savedPorts) {
            openPorts.add(OpenPort(port, "", true))
        }
        for (app in enabledApps) {
            openPorts.add(OpenPort(-1, app, true))
        }
        _ports.value = openPorts
    }

    private fun startSftpServer(debianService: DebianServiceBase, cid: Int) {
        val sftpToken = java.util.UUID.randomUUID().toString()
        val callback =
            object : com.android.virtualization.debian.aidl.ISftpServerCallback.Stub() {
                @RequiresNoPermission
                override fun onSftpServerStarted(port: Int) {
                    handleSftpServerStarted(port, cid, sftpToken)
                }

                @RequiresNoPermission
                override fun onSftpServerFailed(reason: String) {
                    Log.e(TAG, "SFTP server failed to start: $reason")
                }
            }

        try {
            debianService.startSftpServer(sftpToken, callback)
        } catch (e: Exception) {
            Log.e(TAG, "Failed to call startSftpServer", e)
        }
    }

    private fun handleSftpServerStarted(port: Int, cid: Int, sftpToken: String) {
        Log.d(TAG, "SFTP server started successfully on port ${port.toUInt()}")
        scope.launch(Dispatchers.IO) {
            var fd: java.io.FileDescriptor? = null
            try {
                Log.d(TAG, "Connecting to SFTP server on port ${port.toUInt()}...")
                fd = Os.socket(OsConstants.AF_VSOCK, OsConstants.SOCK_STREAM, /* protocol= */ 0)
                val address = VmSocketAddress(port, cid)
                Os.connect(fd, address)

                // Authenticate by transmitting the security token
                val stream = FileOutputStream(fd)
                stream.write((sftpToken + "\n").toByteArray(Charsets.UTF_8))
                stream.flush()
                Log.d(TAG, "SFTP connection authenticated successfully")

                // TODO(b/512201480): Pass the socket file descriptor to the JNI SFTP client.
            } catch (e: Exception) {
                Log.e(TAG, "Failed to connect to SFTP server", e)
            } finally {
                // TODO(b/512201480): Remove when we actually start the SFTP client. This is just
                // cleaning up unused fd's for now.
                closeSocketFd(fd)
            }
        }
    }

    private fun closeSocketFd(fd: java.io.FileDescriptor?) {
        if (fd != null && fd.valid()) {
            try {
                Os.close(fd)
                Log.d(TAG, "SFTP connection closed")
            } catch (e: Exception) {
                Log.e(TAG, "Error closing vsock socket", e)
            }
        }
    }

    companion object {
        private const val TAG = "GuestAgentController"
    }
}

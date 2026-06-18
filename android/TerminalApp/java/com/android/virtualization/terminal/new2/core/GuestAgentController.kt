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
import android.os.ParcelFileDescriptor
import android.system.virtualizationcommon.IGuestAgent
import android.system.virtualmachine.VirtualMachine
import android.util.Log
import com.android.virtualization.debian.aidl.IDebianService
import com.android.virtualization.terminal.ClipboardController
import com.android.virtualization.terminal.DebianService
import com.android.virtualization.terminal.DebianServiceBase
import com.android.virtualization.terminal.PortsStateManager
import com.android.virtualization.terminal.SftpClient
import com.android.virtualization.terminal.StorageBalloonWorker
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

    private val _sftpClient = MutableStateFlow<SftpClient?>(null)
    val sftpClient: StateFlow<SftpClient?> = _sftpClient.asStateFlow()

    private val _ports = MutableStateFlow<List<OpenPort>>(emptyList())
    val ports: StateFlow<List<OpenPort>> = _ports.asStateFlow()

    private val portsListener =
        object : PortsStateManager.Listener {
            override fun onPortsStateUpdated(oldActivePorts: Set<Int>, newActivePorts: Set<Int>) {
                updatePortsState()
            }
        }

    suspend fun start(vm: VirtualMachine, guestAgent: IGuestAgent, service: IDebianService) {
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
            DebianService(context, scope, vm.cid, guestAgent, service).also {
                it.startStreamingLogs("journald")
                it.startStreamingLogs("syslog")
                it.startStreamingLogs("dmesg")
                StorageBalloonWorker.start(context, it)
                startSftpServer(it, vm)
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
        val client = _sftpClient.value
        _sftpClient.value = null
        client?.close()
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

    private fun startSftpServer(debianService: DebianServiceBase, vm: VirtualMachine) {
        val sftpToken = java.util.UUID.randomUUID().toString()
        val callback =
            object : com.android.virtualization.debian.aidl.ISftpServerCallback.Stub() {
                @RequiresNoPermission
                override fun onSftpServerStarted(port: Int) {
                    handleSftpServerStarted(port, vm, sftpToken, debianService)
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

    private fun handleSftpServerStarted(
        port: Int,
        vm: VirtualMachine,
        sftpToken: String,
        startedService: DebianServiceBase,
    ) {
        Log.d(TAG, "SFTP server started successfully on port ${port.toUInt()}")
        scope.launch(Dispatchers.IO) {
            var pfd: ParcelFileDescriptor? = null
            var client: SftpClient? = null
            try {
                Log.d(TAG, "Connecting to SFTP server on port ${port.toUInt()}...")
                // vsock ports are unsigned 32-bit integers. Since Java/Kotlin Int is signed,
                // we represent it as a Long and mask it to treat it as unsigned.
                val unsignedPort = port.toLong() and 0xFFFFFFFFL
                pfd = vm.connectVsock(unsignedPort)

                client = SftpClient(pfd, sftpToken)
                pfd = null // Ownership transferred to SftpClient

                // Switch back to the control thread (which scope runs on) to safely modify
                // state and prevent races with stop() or VM restarts, maintaining the
                // single-threaded event loop model.
                withContext(scope.coroutineContext) {
                    if (debianService === startedService) {
                        val oldClient = _sftpClient.value
                        _sftpClient.value = client
                        client = null // Registered successfully, prevent closing in finally
                        oldClient?.close()
                        Log.d(TAG, "SFTP connection established and registered")
                    } else {
                        Log.w(TAG, "VM instance changed, closing stale SFTP client")
                    }
                }
            } catch (e: Exception) {
                Log.e(TAG, "Failed to connect to SFTP server", e)
            } finally {
                pfd?.close()
                client?.close()
            }
        }
    }

    companion object {
        private const val TAG = "GuestAgentController"
    }
}

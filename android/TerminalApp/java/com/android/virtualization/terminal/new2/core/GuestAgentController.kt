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

import android.content.Context
import android.system.virtualizationcommon.IGuestAgent
import android.util.Log
import com.android.virtualization.debian.aidl.IDebianService
import com.android.virtualization.terminal.ClipboardController
import com.android.virtualization.terminal.DebianService
import com.android.virtualization.terminal.DebianServiceBase
import com.android.virtualization.terminal.PortsStateManager
import com.android.virtualization.terminal.StorageBalloonWorker
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

data class OpenPort(val port: Int, val name: String, val isForwarded: Boolean) {
    fun isSaved() = name.isEmpty()
}

class GuestAgentController(
    private val context: Context,
    private val aidlGuestAgent: Boolean,
    private val scope: CoroutineScope,
) {
    private var debianService: DebianServiceBase? = null
    private var clipboardController: ClipboardController? = null
    private var debianServiceBinder: IDebianService? = null
    private val portsStateManager = PortsStateManager.getInstance(context)

    private val _ports = MutableStateFlow<List<OpenPort>>(emptyList())
    val ports: StateFlow<List<OpenPort>> = _ports.asStateFlow()

    private val portsListener =
        object : PortsStateManager.Listener {
            override fun onPortsStateUpdated(oldActivePorts: Set<Int>, newActivePorts: Set<Int>) {
                updatePortsState()
            }
        }

    @Synchronized
    fun start(cid: Int, guestAgent: IGuestAgent, service: IDebianService) {
        Log.d(TAG, "Starting guest agent controller with AIDL")
        this.debianServiceBinder = service

        if (!aidlGuestAgent) {
            Log.w(TAG, "Ignoring AIDL setup. soong generated CIDATA is required")
            return
        }
        if (debianService != null) {
            Log.w(TAG, "GuestAgentController is started again. It might had been crashed.")
            stop() // Safely stop existing before recreating
        }
        debianService = DebianService(context, scope, cid, guestAgent, service)
        debianService?.startStreamingLogs("journald")
        debianService?.startStreamingLogs("syslog")
        debianService?.startStreamingLogs("dmesg")
        clipboardController = ClipboardController(context, service)
        portsStateManager.registerListener(portsListener)
        updatePortsState()
        StorageBalloonWorker.start(context, debianService!!)
    }

    @Synchronized
    fun stop() {
        portsStateManager.unregisterListener(portsListener)
        clipboardController?.onDestroy()
        clipboardController = null
        debianServiceBinder = null
        stopDebianServer()
    }

    @Synchronized
    fun pullClipboardFromGuest() {
        clipboardController?.pullFromGuest()
    }

    @Synchronized
    fun pushClipboardToGuest() {
        clipboardController?.pushToGuestIfNeeded()
    }

    @Synchronized
    fun shutdownVm() {
        debianService?.shutdownDebian()
    }

    fun enablePortForwarding(port: Int, enable: Boolean) {
        portsStateManager.updateEnabledPort(port, enable)
    }

    fun updateDns(dnsServers: List<String>) {
        try {
            Log.d(TAG, "Calling updateDns RPC with $dnsServers")
            debianServiceBinder?.updateDns(dnsServers.toTypedArray())
        } catch (e: Exception) {
            Log.e(TAG, "Failed to call updateDns RPC", e)
        }
    }

    private fun updatePortsState() {
        val activePorts = portsStateManager.getActivePorts()
        val enabledPorts = portsStateManager.getEnabledPorts()
        val openPorts =
            activePorts
                .mapNotNull { port ->
                    portsStateManager.getActivePortInfo(port)?.let {
                        OpenPort(it.port, it.comm, enabledPorts.contains(port))
                    }
                }
                .toMutableList()
        val savedPorts = enabledPorts.subtract(activePorts)
        for (port in savedPorts) {
            openPorts.add(OpenPort(port, "", true))
        }
        _ports.value = openPorts
    }

    private fun stopDebianServer() {
        debianService?.stop()
        debianService = null
    }

    companion object {
        private const val TAG = "GuestAgentController"
    }
}

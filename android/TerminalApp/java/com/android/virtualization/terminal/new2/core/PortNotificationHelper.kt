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
package com.android.virtualization.terminal.new2.core

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.widget.Toast
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.new2.ui.MainActivity
import com.android.virtualization.terminal.new2.ui.main.SettingsViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

class PortNotificationHelper(
    private val context: Context,
    private val coroutineScope: CoroutineScope,
) {
    private val pendingNewPorts = mutableSetOf<OpenPort>()
    private var notificationJob: Job? = null
    private val nm = context.getSystemService(NotificationManager::class.java)

    fun onPortsChanged(currentPorts: List<OpenPort>, previousPorts: Set<Int>) {
        val currentPortSet = currentPorts.map { it.port }.toSet()
        val newPorts = currentPorts.filter { it.port !in previousPorts && !it.isForwarded }

        if (newPorts.isNotEmpty()) {
            pendingNewPorts.addAll(newPorts)
            triggerNotificationDelayed()
        }

        val closedPorts = previousPorts - currentPortSet
        closedPorts.forEach { portId ->
            pendingNewPorts.removeAll { it.port == portId }
            // TODO(b/517682047): Update combined notification content if only a subset of ports are
            // closed.
            nm.cancel(portId)
        }
        if (currentPortSet.isEmpty()) {
            nm.cancel(COMBINED_PORT_NOTIFICATION_ID)
        }
    }

    fun handleAutoForwardEnable(ports: IntArray?) {
        val sharedPref =
            context.getSharedPreferences(SettingsViewModel.PREFS_NAME, Context.MODE_PRIVATE)
        sharedPref.edit().putBoolean(SettingsViewModel.KEY_AUTO_FORWARD_ALL_PORTS, true).apply()

        // Show toast to notify user that auto-forward has been enabled globally,
        // reducing the risk of accidental activation.
        Toast.makeText(context, R.string.toast_auto_forward_enabled, Toast.LENGTH_SHORT).show()

        ports?.forEach { port ->
            VmController.enablePortForwarding(port, true)
            nm.cancel(port)
        }
        nm.cancel(COMBINED_PORT_NOTIFICATION_ID)
    }

    fun handlePortForwardMultiple(ports: IntArray?, enable: Boolean) {
        ports?.forEach { port -> VmController.enablePortForwarding(port, enable) }
        nm.cancel(COMBINED_PORT_NOTIFICATION_ID)
    }

    private fun triggerNotificationDelayed() {
        if (notificationJob?.isActive == true) return

        notificationJob =
            coroutineScope.launch {
                delay(PORT_EVENT_BUFFER_DELAY_MS)

                val portsToNotify = pendingNewPorts.toList()
                pendingNewPorts.clear()

                if (portsToNotify.isNotEmpty()) {
                    val sharedPref =
                        context.getSharedPreferences(
                            SettingsViewModel.PREFS_NAME,
                            Context.MODE_PRIVATE,
                        )
                    val autoForwardAll =
                        sharedPref.getBoolean(SettingsViewModel.KEY_AUTO_FORWARD_ALL_PORTS, false)

                    if (autoForwardAll) {
                        portsToNotify.forEach { port ->
                            VmController.enablePortForwarding(port.port, true)
                        }
                    } else {
                        showPortNotification(portsToNotify)
                    }
                }
            }
    }

    private fun showPortNotification(ports: List<OpenPort>) {
        if (ports.size == 1) {
            val port = ports[0]
            val notification = createPortNotification(port)
            nm.notify(port.port, notification)
        } else if (ports.size > 1) {
            val notification = createCombinedPortNotification(ports)
            nm.notify(COMBINED_PORT_NOTIFICATION_ID, notification)
        }
    }

    private fun createPortNotification(port: OpenPort): Notification {
        val pendingIntent = getPortSettingsPendingIntent(port.port)

        val acceptIntent =
            Intent(context, VmService::class.java).apply {
                action = VmService.ACTION_PORT_FORWARD
                putExtra(VmService.EXTRA_PORT, port.port)
                putExtra(VmService.EXTRA_ENABLE, true)
            }
        val acceptPending =
            PendingIntent.getService(
                context,
                port.port * 2,
                acceptIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

        val denyIntent =
            Intent(context, VmService::class.java).apply {
                action = VmService.ACTION_PORT_FORWARD
                putExtra(VmService.EXTRA_PORT, port.port)
                putExtra(VmService.EXTRA_ENABLE, false)
            }
        val denyPending =
            PendingIntent.getService(
                context,
                port.port * 2 + 1,
                denyIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

        val alwaysAllowPending =
            getAlwaysAllowPendingIntent(intArrayOf(port.port), port.port * 2 + 2)

        return Notification.Builder(context, PORT_CHANNEL_ID)
            .setContentTitle(context.getString(R.string.notif_port_title_request))
            .setContentText(
                context.getString(R.string.notif_port_content_request, port.port, port.name)
            )
            .setSmallIcon(R.drawable.ic_terminal)
            .setContentIntent(pendingIntent)
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_accept),
                        acceptPending,
                    )
                    .build()
            )
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_deny),
                        denyPending,
                    )
                    .build()
            )
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_always_allow),
                        alwaysAllowPending,
                    )
                    .build()
            )
            .build()
    }

    private fun createCombinedPortNotification(ports: List<OpenPort>): Notification {
        val pendingIntent = getPortSettingsPendingIntent(COMBINED_PORT_NOTIFICATION_ID)

        val portNumbers = ports.map { it.port }.toIntArray()
        val portsString = ports.joinToString(", ") { "${it.port} (${it.name})" }

        val acceptIntent =
            Intent(context, VmService::class.java).apply {
                action = VmService.ACTION_PORT_FORWARD_MULTIPLE
                putExtra(VmService.EXTRA_PORTS, portNumbers)
                putExtra(VmService.EXTRA_ENABLE, true)
            }
        val acceptPending =
            PendingIntent.getService(
                context,
                1001,
                acceptIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

        val denyIntent =
            Intent(context, VmService::class.java).apply {
                action = VmService.ACTION_PORT_FORWARD_MULTIPLE
                putExtra(VmService.EXTRA_PORTS, portNumbers)
                putExtra(VmService.EXTRA_ENABLE, false)
            }
        val denyPending =
            PendingIntent.getService(
                context,
                1002,
                denyIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )

        val alwaysAllowPending = getAlwaysAllowPendingIntent(portNumbers, 1003)

        return Notification.Builder(context, PORT_CHANNEL_ID)
            .setContentTitle(context.getString(R.string.notif_port_title_request_multiple))
            .setContentText(
                context.getString(R.string.notif_port_content_request_multiple, portsString)
            )
            .setSmallIcon(R.drawable.ic_terminal)
            .setContentIntent(pendingIntent)
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_accept_all),
                        acceptPending,
                    )
                    .build()
            )
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_deny_all),
                        denyPending,
                    )
                    .build()
            )
            .addAction(
                Notification.Action.Builder(
                        null,
                        context.getString(R.string.notif_port_action_always_allow),
                        alwaysAllowPending,
                    )
                    .build()
            )
            .build()
    }

    private fun getPortSettingsPendingIntent(requestCode: Int): PendingIntent {
        val intent =
            Intent(context, MainActivity::class.java).apply {
                action = MainActivity.ACTION_OPEN_SETTINGS_PORT
                flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP
            }
        return PendingIntent.getActivity(
            context,
            requestCode,
            intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    private fun getAlwaysAllowPendingIntent(ports: IntArray, requestCode: Int): PendingIntent {
        val alwaysAllowIntent =
            Intent(context, VmService::class.java).apply {
                action = VmService.ACTION_PORT_AUTO_FORWARD_ENABLE
                putExtra(VmService.EXTRA_PORTS, ports)
            }
        return PendingIntent.getService(
            context,
            requestCode,
            alwaysAllowIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    companion object {
        private const val COMBINED_PORT_NOTIFICATION_ID = 99999
        // Buffer delay to combine multiple port forwarding events into a single notification.
        private const val PORT_EVENT_BUFFER_DELAY_MS = 1000L
        internal const val PORT_CHANNEL_ID = "vm_port_channel"
    }
}

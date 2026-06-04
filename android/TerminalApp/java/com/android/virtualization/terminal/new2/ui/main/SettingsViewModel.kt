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
package com.android.virtualization.terminal.new2.ui.main

import android.app.ActivityManager
import android.app.Application
import android.content.Context
import android.content.SharedPreferences
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.android.virtualization.terminal.new2.core.Installer
import com.android.virtualization.terminal.new2.core.VmController
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn

enum class DisplayResolution(val scale: Float) {
    FULL(1.0f),
    HALF(0.5f),
    QUARTER(0.25f),
}

class SettingsViewModel(application: Application) : AndroidViewModel(application) {
    private val sharedPref = application.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    private val _currentMemoryMb =
        MutableStateFlow(sharedPref.getInt(KEY_MEMORY_MIB, DEFAULT_MEMORY_MIB))
    val currentMemoryMb: StateFlow<Int> = _currentMemoryMb.asStateFlow()

    private val _displayResolution =
        MutableStateFlow(
            sharedPref.getString(KEY_DISPLAY_RESOLUTION, DisplayResolution.HALF.name)!!
        )
    val displayResolution: StateFlow<DisplayResolution> =
        _displayResolution
            .map { DisplayResolution.valueOf(it) }
            .stateIn(viewModelScope, SharingStarted.WhileSubscribed(), DisplayResolution.HALF)

    private val _keepAwakeMinutes = MutableStateFlow(sharedPref.getInt(KEY_KEEP_AWAKE, 0))
    val keepAwakeMinutes: StateFlow<Int> = _keepAwakeMinutes.asStateFlow()

    private val _consoleType =
        MutableStateFlow(sharedPref.getString(KEY_CONSOLE_TYPE, DEFAULT_CONSOLE_TYPE)!!)
    val consoleType: StateFlow<String> = _consoleType.asStateFlow()

    private val _fontSize = MutableStateFlow(sharedPref.getInt(KEY_FONT_SIZE, DEFAULT_FONT_SIZE))
    val fontSize: StateFlow<Int> = _fontSize.asStateFlow()

    private val _isManualZoom = MutableStateFlow(sharedPref.getBoolean(KEY_IS_MANUAL_ZOOM, false))
    val isManualZoom: StateFlow<Boolean> = _isManualZoom.asStateFlow()

    private val _autoForwardAllPorts =
        MutableStateFlow(sharedPref.getBoolean(KEY_AUTO_FORWARD_ALL_PORTS, false))
    val autoForwardAllPorts: StateFlow<Boolean> = _autoForwardAllPorts.asStateFlow()

    private val sharedPrefListener =
        SharedPreferences.OnSharedPreferenceChangeListener { _, key ->
            when (key) {
                KEY_MEMORY_MIB -> {
                    _currentMemoryMb.value = sharedPref.getInt(KEY_MEMORY_MIB, DEFAULT_MEMORY_MIB)
                }
                KEY_DISPLAY_RESOLUTION -> {
                    _displayResolution.value =
                        sharedPref.getString(KEY_DISPLAY_RESOLUTION, DisplayResolution.HALF.name)!!
                }
                KEY_KEEP_AWAKE -> {
                    _keepAwakeMinutes.value = sharedPref.getInt(KEY_KEEP_AWAKE, 0)
                }
                KEY_CONSOLE_TYPE -> {
                    _consoleType.value =
                        sharedPref.getString(KEY_CONSOLE_TYPE, DEFAULT_CONSOLE_TYPE)!!
                }
                KEY_FONT_SIZE -> {
                    _fontSize.value = sharedPref.getInt(KEY_FONT_SIZE, DEFAULT_FONT_SIZE)
                }
                KEY_IS_MANUAL_ZOOM -> {
                    _isManualZoom.value = sharedPref.getBoolean(KEY_IS_MANUAL_ZOOM, false)
                }
                KEY_AUTO_FORWARD_ALL_PORTS -> {
                    _autoForwardAllPorts.value =
                        sharedPref.getBoolean(KEY_AUTO_FORWARD_ALL_PORTS, false)
                }
            }
        }

    init {
        sharedPref.registerOnSharedPreferenceChangeListener(sharedPrefListener)
    }

    val maxMemoryMb: Int = calculateMaxMemoryMb(application)

    private val _showRebootDialog = MutableStateFlow(false)
    val showRebootDialog: StateFlow<Boolean> = _showRebootDialog.asStateFlow()

    private val _showKeepAwakeDialog = MutableStateFlow(false)
    val showKeepAwakeDialog: StateFlow<Boolean> = _showKeepAwakeDialog.asStateFlow()

    private val _showMemoryDialog = MutableStateFlow(false)
    val showMemoryDialog: StateFlow<Boolean> = _showMemoryDialog.asStateFlow()

    private val _showConsoleTypeDialog = MutableStateFlow(false)
    val showConsoleTypeDialog: StateFlow<Boolean> = _showConsoleTypeDialog.asStateFlow()

    fun setMemoryMb(mb: Int) {
        if (mb != _currentMemoryMb.value) {
            sharedPref.edit().putInt(KEY_MEMORY_MIB, mb).apply()
            _currentMemoryMb.value = mb
            _showRebootDialog.value = true
        }
    }

    fun setDisplayResolution(resolution: DisplayResolution) {
        if (resolution.name != _displayResolution.value) {
            sharedPref.edit().putString(KEY_DISPLAY_RESOLUTION, resolution.name).apply()
            _displayResolution.value = resolution.name
        }
    }

    fun setKeepAwakeMinutes(minutes: Int) {
        if (minutes != _keepAwakeMinutes.value) {
            sharedPref.edit().putInt(KEY_KEEP_AWAKE, minutes).apply()
            _keepAwakeMinutes.value = minutes
        }
    }

    fun setConsoleType(type: String) {
        if (type != _consoleType.value) {
            sharedPref.edit().putString(KEY_CONSOLE_TYPE, type).apply()
            _consoleType.value = type
        }
    }

    fun setFontSize(size: Int) {
        setFontSize(size, isManual = true)
    }

    fun setFontSize(size: Int, isManual: Boolean) {
        val coerced = size.coerceIn(MIN_FONT_SIZE, MAX_FONT_SIZE)
        if (coerced != _fontSize.value || isManual != _isManualZoom.value) {
            sharedPref
                .edit()
                .putInt(KEY_FONT_SIZE, coerced)
                .putBoolean(KEY_IS_MANUAL_ZOOM, isManual)
                .apply()
            _fontSize.value = coerced
            _isManualZoom.value = isManual
        }
    }

    fun resetFontSize() {
        setFontSize(DEFAULT_FONT_SIZE, isManual = false)
    }

    fun setAutoForwardAllPorts(enabled: Boolean) {
        if (enabled != _autoForwardAllPorts.value) {
            sharedPref.edit().putBoolean(KEY_AUTO_FORWARD_ALL_PORTS, enabled).apply()
            _autoForwardAllPorts.value = enabled
        }
    }

    fun setShowKeepAwakeDialog(show: Boolean) {
        _showKeepAwakeDialog.value = show
    }

    fun setShowMemoryDialog(show: Boolean) {
        _showMemoryDialog.value = show
    }

    fun setShowConsoleTypeDialog(show: Boolean) {
        _showConsoleTypeDialog.value = show
    }

    fun dismissRebootDialog() {
        _showRebootDialog.value = false
    }

    override fun onCleared() {
        super.onCleared()
        sharedPref.unregisterOnSharedPreferenceChangeListener(sharedPrefListener)
    }

    private fun calculateMaxMemoryMb(context: Context): Int {
        val activityManager = context.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val memoryInfo = ActivityManager.MemoryInfo()
        activityManager.getMemoryInfo(memoryInfo)
        // Set maximum to 70% of total system RAM
        return (memoryInfo.totalMem / (1024 * 1024) * 0.7).toInt()
    }

    // Recovery related operations moved from RecoveryPage
    suspend fun resetTerminal(backup: Boolean) {
        VmController.stop()
        Installer.uninstall(backup)
    }

    suspend fun deleteBackup(): Boolean {
        return Installer.deleteBackup()
    }

    fun hasBackup(): Boolean {
        return Installer.hasBackup()
    }

    companion object {
        internal const val PREFS_NAME = "terminal_settings"
        internal const val KEY_MEMORY_MIB = "memory_mib"
        internal const val KEY_DISPLAY_RESOLUTION = "display_resolution"
        internal const val KEY_KEEP_AWAKE = "keep_awake"
        internal const val KEY_CONSOLE_TYPE = "console_type"
        internal const val KEY_FONT_SIZE = "font_size"
        internal const val KEY_IS_MANUAL_ZOOM = "is_manual_zoom"
        internal const val KEY_AUTO_FORWARD_ALL_PORTS = "auto_forward_all_ports"
        const val DEFAULT_MEMORY_MIB = 1024
        const val MIN_MEMORY_MIB = 200
        const val DEFAULT_CONSOLE_TYPE = "ttyd"
        const val CONSOLE_TYPE_VIRTIO_CONSOLE = "virtio_console"
        const val DEFAULT_FONT_SIZE = 13
        const val MIN_FONT_SIZE = 5
        const val MAX_FONT_SIZE = 50
    }
}

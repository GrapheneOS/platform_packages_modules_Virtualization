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
package com.android.virtualization.terminal.new2.ui

import android.app.Activity
import android.app.WindowConfiguration.WINDOWING_MODE_FREEFORM
import android.provider.Settings
import android.util.Log
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.OpenInNew
import androidx.compose.material.icons.filled.Remove
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.android.virtualization.terminal.Application
import com.android.virtualization.terminal.BetterBugLauncher
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.new2.core.InstallState
import com.android.virtualization.terminal.new2.core.Installer
import com.android.virtualization.terminal.new2.core.VmController
import com.android.virtualization.terminal.new2.ui.main.DisplayState
import com.android.virtualization.terminal.new2.ui.main.MainUiState
import com.android.virtualization.terminal.new2.ui.main.MainViewModel
import com.android.virtualization.terminal.new2.ui.main.SettingsViewModel
import kotlinx.coroutines.flow.collect

@Composable
fun MainScreen(viewModel: MainViewModel) {
    val uiState by viewModel.uiState.collectAsStateWithLifecycle()
    val installState by Installer.installState.collectAsStateWithLifecycle()
    val showSettings by viewModel.showSettings.collectAsStateWithLifecycle()
    val showGlobalForwardingDialog by
        viewModel.showGlobalForwardingDialog.collectAsStateWithLifecycle()
    val isFontAdjustMode by viewModel.isFontAdjustMode.collectAsStateWithLifecycle()
    val isFullscreen by viewModel.isFullscreen.collectAsStateWithLifecycle()
    val hasMandatoryPermissions by viewModel.hasMandatoryPermissions.collectAsStateWithLifecycle()

    if (showGlobalForwardingDialog) {
        GlobalForwardingDialog(viewModel = viewModel)
    }

    var lastValidState by remember { mutableStateOf<MainUiState>(MainUiState.Ready) }
    if (uiState !is MainUiState.Error) {
        lastValidState = uiState
    }

    val snackbarHostState = remember { SnackbarHostState() }
    val context = LocalContext.current
    val activity = context as Activity
    val settingsViewModel: SettingsViewModel =
        viewModel(viewModelStoreOwner = activity as androidx.lifecycle.ViewModelStoreOwner)
    val configuration = LocalConfiguration.current
    val isLargeScreen = configuration.screenWidthDp >= 600 && configuration.screenHeightDp >= 600
    val isFreeformWindow =
        configuration.windowConfiguration.windowingMode == WINDOWING_MODE_FREEFORM
    val showAsDialog = isLargeScreen || isFreeformWindow

    val snackbarMessage by viewModel.snackbarMessage.collectAsStateWithLifecycle()
    // Handle snackbar messages from MainViewModel, such as theme import errors via
    // external Intents. This is necessary because these events are processed in
    // MainViewModel before any specific settings UI is shown.
    LaunchedEffect(snackbarMessage) {
        snackbarMessage?.let {
            snackbarHostState.showSnackbar(it)
            viewModel.clearSnackbarMessage()
        }
    }

    PermissionChecker(viewModel, snackbarHostState)

    LaunchedEffect(Unit) {
        viewModel.errorEvent.collect { handler ->
            handleError(activity, snackbarHostState, handler, viewModel, settingsViewModel)
        }
    }

    LaunchedEffect(Unit) {
        viewModel.uiState.collect { state ->
            when (state) {
                is MainUiState.Ready -> {
                    snackbarHostState.currentSnackbarData?.dismiss()
                }
                is MainUiState.Stopped -> activity.finishAndRemoveTask()
                else -> {}
            }
        }
    }

    Scaffold(snackbarHost = { SnackbarHost(hostState = snackbarHostState) }) { innerPadding ->
        val padding = if (isFullscreen) PaddingValues(0.dp) else innerPadding

        Box(modifier = Modifier.fillMaxSize()) {
            Box(modifier = Modifier.padding(padding).fillMaxSize()) {
                if (!hasMandatoryPermissions) {
                    PermissionScreen(viewModel = viewModel)
                } else if (installState !is InstallState.Installed) {
                    InstallScreen(snackbarHostState = snackbarHostState)
                } else
                    when (val state = lastValidState) {
                        is MainUiState.Ready -> {
                            // VM will soon be booting
                        }
                        is MainUiState.Stopped -> {
                            // Activity will finish
                        }
                        is MainUiState.Booting -> BootingScreen()
                        is MainUiState.Running -> RunningScreen(state, viewModel)
                        is MainUiState.Stopping -> BootingScreen() // TODO: show the shutdown screen
                        else -> {}
                    }
            }

            if (showAsDialog) {
                if (showSettings && !isFontAdjustMode) {
                    Dialog(
                        onDismissRequest = { viewModel.setShowSettings(false) },
                        properties = DialogProperties(usePlatformDefaultWidth = false),
                    ) {
                        Box(
                            modifier = Modifier.fillMaxSize(),
                            contentAlignment = Alignment.Center,
                        ) {
                            Surface(
                                modifier = Modifier.fillMaxWidth(0.7f).fillMaxHeight(0.8f),
                                shape = MaterialTheme.shapes.extraLarge,
                            ) {
                                SettingsScreen(onBack = { viewModel.setShowSettings(false) })
                            }
                        }
                    }
                }
            } else {
                AnimatedVisibility(
                    visible = showSettings && !isFontAdjustMode,
                    enter = slideInHorizontally(initialOffsetX = { it }),
                    exit = slideOutHorizontally(targetOffsetX = { it }),
                ) {
                    SettingsScreen(onBack = { viewModel.setShowSettings(false) })
                }
            }

            if (isFontAdjustMode) {
                FontAdjustOverlay(viewModel = viewModel, settingsViewModel = settingsViewModel)
            }
        }
    }
}

@Composable
fun BootingScreen() {
    Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        CircularProgressIndicator()
    }
}

@Composable
fun RunningScreen(state: MainUiState.Running, viewModel: MainViewModel) {
    val tabs by viewModel.tabs.collectAsStateWithLifecycle()
    val selectedTabId by viewModel.selectedTabId.collectAsStateWithLifecycle()
    val displayState by viewModel.displayState.collectAsStateWithLifecycle()
    val isFullscreen by viewModel.isFullscreen.collectAsStateWithLifecycle()
    val useVirtioConsole by VmController.useVirtioConsole.collectAsStateWithLifecycle()

    BoxWithConstraints {
        val isCompact = maxWidth < 600.dp
        Column {
            if (!isFullscreen) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface),
                ) {
                    Box(modifier = Modifier.weight(1f)) {
                        if (!useVirtioConsole) {
                            TerminalTabBar(
                                tabs = tabs,
                                selectedTabId =
                                    if (displayState == DisplayState.Normal) null
                                    else selectedTabId,
                                onTabSelected = { viewModel.selectTab(it) },
                                onTabClosed = { viewModel.closeTab(it) },
                                onAddTab = { viewModel.addTab() },
                            )
                        }
                    }
                    DisplayController(viewModel = viewModel)
                    if (isCompact) {
                        TerminalOverflowMenu(viewModel = viewModel)
                    } else {
                        IconButton(onClick = { viewModel.createNewWindow() }) {
                            Icon(
                                Icons.Default.OpenInNew,
                                contentDescription = stringResource(R.string.action_new_window),
                            )
                        }
                        IconButton(
                            onClick = {
                                viewModel.setShowSettings(true)
                                viewModel.setIsImeVisible(false)
                            }
                        ) {
                            Icon(
                                Icons.Default.Settings,
                                contentDescription = stringResource(R.string.action_settings),
                            )
                        }
                    }
                }
            }
            if (displayState == DisplayState.Normal) {
                Box(modifier = Modifier.fillMaxSize()) {
                    // Wrap with key(isFullscreen) to force recreation of DisplayScreen (and its
                    // internal SurfaceView and DisplayProvider) when toggling fullscreen.
                    // This ensures that the VM display is correctly updated to the new
                    // layout dimensions.
                    key(isFullscreen) { DisplayScreen(viewModel = viewModel) }
                }
            } else {
                selectedTabId?.let { TerminalScreen(state.terminalAddress, it, viewModel) }
            }
        }
    }
}

private suspend fun handleError(
    activity: Activity,
    snackbarHostState: SnackbarHostState,
    handler: MainUiState.ErrorHandler,
    viewModel: MainViewModel,
    settingsViewModel: SettingsViewModel,
) {
    Log.i("MainScreen", "handleError called with: $handler")
    val (messageId, actionLabel, action) =
        when (handler) {
            is MainUiState.ErrorHandler.ReportBug -> {
                val actionLabel =
                    if (Application.betterBugEnabled)
                        activity.getString(R.string.error_btn_report_bug)
                    else null
                Triple(
                    R.string.error_title,
                    actionLabel,
                    {
                        val error = handler.error
                        val exception = error as? Exception ?: Exception(error)
                        BetterBugLauncher.launchBetterBugActivity(activity, exception)
                    },
                )
            }
            is MainUiState.ErrorHandler.OomError ->
                Triple(
                    R.string.error_oom_message,
                    activity.getString(R.string.error_btn_settings),
                    {
                        settingsViewModel.setShowMemoryDialog(true)
                        viewModel.openSettings(SettingsDestination.Advanced)
                    },
                )
        }

    val result =
        snackbarHostState.showSnackbar(
            message = activity.getString(messageId),
            actionLabel = actionLabel,
            duration = SnackbarDuration.Indefinite,
        )
    if (result == SnackbarResult.ActionPerformed) {
        action()
    }
}

@Composable
fun FontAdjustOverlay(viewModel: MainViewModel, settingsViewModel: SettingsViewModel) {
    val fontSize by settingsViewModel.fontSize.collectAsStateWithLifecycle()
    // Back up the initial font size when the overlay is first displayed.
    val initialFontSize = remember { fontSize }
    var textValue by remember(fontSize) { mutableStateOf(fontSize.toString()) }
    val currentParsedSize = textValue.toIntOrNull()
    val isError =
        currentParsedSize == null ||
            currentParsedSize !in SettingsViewModel.MIN_FONT_SIZE..SettingsViewModel.MAX_FONT_SIZE

    AlertDialog(
        onDismissRequest = {
            settingsViewModel.setFontSize(initialFontSize)
            viewModel.stopFontAdjustMode()
            viewModel.setShowSettings(false)
        },
        title = { Text(stringResource(R.string.settings_font_size_title)) },
        text = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.Center,
                modifier = Modifier.fillMaxWidth().padding(vertical = 16.dp),
            ) {
                // Decrease [-] button
                IconButton(
                    onClick = {
                        currentParsedSize?.let {
                            if (it > SettingsViewModel.MIN_FONT_SIZE) {
                                val newSize = it - 1
                                textValue = newSize.toString()
                                settingsViewModel.setFontSize(newSize)
                            }
                        }
                    },
                    enabled =
                        currentParsedSize != null &&
                            currentParsedSize > SettingsViewModel.MIN_FONT_SIZE,
                ) {
                    Icon(imageVector = Icons.Default.Remove, contentDescription = "Decrease")
                }

                // Manual size text field
                OutlinedTextField(
                    value = textValue,
                    onValueChange = { newValue ->
                        if (newValue.isEmpty() || newValue.all { it.isDigit() }) {
                            textValue = newValue
                            newValue.toIntOrNull()?.let {
                                if (
                                    it in
                                        SettingsViewModel.MIN_FONT_SIZE..SettingsViewModel
                                                .MAX_FONT_SIZE
                                ) {
                                    settingsViewModel.setFontSize(it)
                                }
                            }
                        }
                    },
                    isError = isError,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    modifier = Modifier.width(80.dp).padding(horizontal = 8.dp),
                    textStyle =
                        MaterialTheme.typography.bodyLarge.copy(textAlign = TextAlign.Center),
                    singleLine = true,
                )

                // Increase [+] button
                IconButton(
                    onClick = {
                        currentParsedSize?.let {
                            if (it < SettingsViewModel.MAX_FONT_SIZE) {
                                val newSize = it + 1
                                textValue = newSize.toString()
                                settingsViewModel.setFontSize(newSize)
                            }
                        }
                    },
                    enabled =
                        currentParsedSize != null &&
                            currentParsedSize < SettingsViewModel.MAX_FONT_SIZE,
                ) {
                    Icon(imageVector = Icons.Default.Add, contentDescription = "Increase")
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = {
                    currentParsedSize?.let {
                        if (
                            it in SettingsViewModel.MIN_FONT_SIZE..SettingsViewModel.MAX_FONT_SIZE
                        ) {
                            settingsViewModel.setFontSize(it)
                        }
                    }
                    viewModel.stopFontAdjustMode()
                    viewModel.setShowSettings(false)
                },
                enabled = !isError,
            ) {
                Text(stringResource(android.R.string.ok))
            }
        },
        dismissButton = {
            TextButton(
                onClick = {
                    settingsViewModel.setFontSize(initialFontSize)
                    viewModel.stopFontAdjustMode()
                    viewModel.setShowSettings(false)
                }
            ) {
                Text(stringResource(android.R.string.cancel))
            }
        },
    )
}

@Composable
fun TerminalOverflowMenu(viewModel: MainViewModel) {
    var expanded by remember { mutableStateOf(false) }

    Box {
        IconButton(onClick = { expanded = true }) {
            Icon(Icons.Default.MoreVert, contentDescription = stringResource(R.string.more_options))
        }
        DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
            DropdownMenuItem(
                text = { Text(stringResource(R.string.menu_new_window)) },
                onClick = {
                    expanded = false
                    viewModel.createNewWindow()
                },
                leadingIcon = { Icon(Icons.Default.OpenInNew, contentDescription = null) },
            )
            DropdownMenuItem(
                text = { Text(stringResource(R.string.settings_title)) },
                onClick = {
                    expanded = false
                    viewModel.setShowSettings(true)
                    viewModel.setIsImeVisible(false)
                },
                leadingIcon = { Icon(Icons.Default.Settings, contentDescription = null) },
            )
        }
    }
}

@Composable
fun GlobalForwardingDialog(viewModel: MainViewModel) {
    AlertDialog(
        onDismissRequest = { viewModel.setGlobalForwardingDialog(false) },
        title = { Text(stringResource(R.string.dialog_global_forwarding_title)) },
        text = { Text(stringResource(R.string.dialog_global_forwarding_message)) },
        confirmButton = {
            TextButton(onClick = { viewModel.enableGlobalAutoForwarding() }) {
                Text(stringResource(android.R.string.ok))
            }
        },
        dismissButton = {
            TextButton(onClick = { viewModel.setGlobalForwardingDialog(false) }) {
                Text(stringResource(android.R.string.cancel))
            }
        },
    )
}

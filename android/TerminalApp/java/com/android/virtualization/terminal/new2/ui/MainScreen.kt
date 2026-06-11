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
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.calculateEndPadding
import androidx.compose.foundation.layout.calculateStartPadding
import androidx.compose.foundation.layout.captionBar
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.isCaptionBarVisible
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.systemGestures
import androidx.compose.foundation.layout.tappableElement
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.systemGestureExclusion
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.max
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.PopupProperties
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

/** Minimum guaranteed end padding for the desktop Freeform toolbar when insets are undersized. */
private val FALLBACK_TOOLBAR_END_PADDING = 200.dp

/** Start padding applied to the toolbar to clear left-side window management actions. */
private val TOOLBAR_START_PADDING = 96.dp

/**
 * Minimum fallback spatial allowance reserved for the trailing functional control multi-buttons.
 */
private val CONTROLS_SAFE_WIDTH = 120.dp

/** Corner rounding radius applied to the functional controls standalone container. */
private val CONTROLS_CORNER_RADIUS = 20.dp

/** Interactive touch bounding box dimensions for standard menu action icon buttons. */
private val ICON_BTN_SIZE = 36.dp

/** Width of the application settings overflow popup menu. */
private val MENU_OVERFLOW_WIDTH = 200.dp

/** Corner radius defining the rounded rectangular boundaries of the overflow popup card. */
private val MENU_OVERFLOW_CORNER_RADIUS = 16.dp

/** Shadow elevation drop height applied to the floating overflow menu container. */
private val MENU_OVERFLOW_ELEVATION = 8.dp

/**
 * Physical safe distance margin applied to the trailing edge of the functional controls container
 * (Display Settings, Overflow Menu). Prevents severe touch awkwardness on edge curved displays and
 * ensures robust non-clipped Material touch target metrics when adjacent to system back-gesture
 * boundary zones.
 */
private val CONTROLS_EDGE_MARGIN = 12.dp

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
        val currentUiState = lastValidState
        val isRunning = currentUiState is MainUiState.Running
        val layoutDirection = LocalLayoutDirection.current
        val padding =
            when {
                isFullscreen -> PaddingValues(0.dp)
                isRunning ->
                    PaddingValues(
                        start = innerPadding.calculateStartPadding(layoutDirection),
                        end = innerPadding.calculateEndPadding(layoutDirection),
                        bottom = innerPadding.calculateBottomPadding(),
                        top = 0.dp,
                    )
                else -> innerPadding
            }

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
                        SettingsScreen(onBack = { viewModel.setShowSettings(false) })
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

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun RunningScreen(state: MainUiState.Running, viewModel: MainViewModel) {
    val tabs by viewModel.tabs.collectAsStateWithLifecycle()
    val selectedTabId by viewModel.selectedTabId.collectAsStateWithLifecycle()
    val displayState by viewModel.displayState.collectAsStateWithLifecycle()
    val isFullscreen by viewModel.isFullscreen.collectAsStateWithLifecycle()
    val useVirtioConsole by VmController.useVirtioConsole.collectAsStateWithLifecycle()

    var showOverflowMenu by remember { mutableStateOf(false) }

    BoxWithConstraints {
        val isCompact = maxWidth < 600.dp
        val captionBarInsets = WindowInsets.captionBar
        val isCaptionBarVisible = WindowInsets.isCaptionBarVisible
        val layoutDirection = LocalLayoutDirection.current
        val toolbarModifier =
            if (isCaptionBarVisible) {
                // Programmatically calculate the absolute End insets required to keep toolbar
                // controls strictly out of WindowManager Freeform caption resize boundaries and
                // non-excludable mandatory system touch targets.
                val systemInsetsEnd =
                    WindowInsets.captionBar
                        .union(WindowInsets.systemGestures)
                        .union(WindowInsets.tappableElement)
                        .asPaddingValues()
                        .calculateEndPadding(layoutDirection)

                // Enforce a stable minimum safe bounds fallback to ensure consistent control
                // visibility in edge cases where window insets are uninitialized or undersized.
                val dynamicEndPadding = max(systemInsetsEnd, FALLBACK_TOOLBAR_END_PADDING)

                Modifier.fillMaxWidth()
                    .windowInsetsTopHeight(captionBarInsets)
                    .padding(start = TOOLBAR_START_PADDING, end = dynamicEndPadding)
                    .background(MaterialTheme.colorScheme.surface)
            } else {
                Modifier.fillMaxWidth()
                    .background(MaterialTheme.colorScheme.surface)
                    .windowInsetsPadding(WindowInsets.statusBars.only(WindowInsetsSides.Top))
                    // Completely remove bottom padding (Zero Bottom Gap) to flawlessly connect
                    // multi-tab bases and corner adjoining fillets directly to the terminal view
                    // container:
                    .padding(start = 0.dp, end = 0.dp, top = 4.dp, bottom = 0.dp)
            }

        Column {
            if (!isFullscreen) {
                Box(modifier = toolbarModifier) {
                    val captionEndPadding =
                        WindowInsets.captionBar
                            .asPaddingValues()
                            .calculateEndPadding(LocalLayoutDirection.current)
                    val safeControlsPadding = max(captionEndPadding, CONTROLS_SAFE_WIDTH)

                    Box(
                        // Strictly anchor to BottomStart so multi-tab layouts touch the actual
                        // layout floor without micro vertical margins
                        modifier =
                            Modifier.align(Alignment.BottomStart)
                                .padding(end = safeControlsPadding),
                        contentAlignment = Alignment.BottomStart,
                    ) {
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
                    Surface(
                        shape = RoundedCornerShape(CONTROLS_CORNER_RADIUS),
                        color = MaterialTheme.colorScheme.secondaryContainer,
                        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                        modifier =
                            Modifier.align(Alignment.CenterEnd)
                                .padding(end = CONTROLS_EDGE_MARGIN)
                                .systemGestureExclusion(),
                    ) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            // Ensure standard Material Container Padding to keep interactive touch
                            // targets physically safe from rightmost system edges.
                            modifier =
                                Modifier.padding(
                                    start = 4.dp,
                                    end = 12.dp,
                                    top = 2.dp,
                                    bottom = 2.dp,
                                ),
                        ) {
                            DisplayController(viewModel = viewModel)
                            Box {
                                IconButton(
                                    onClick = { showOverflowMenu = !showOverflowMenu },
                                    modifier = Modifier.size(ICON_BTN_SIZE).systemGestureExclusion(),
                                ) {
                                    Icon(
                                        Icons.Default.MoreVert,
                                        contentDescription = stringResource(R.string.more_options),
                                        tint = MaterialTheme.colorScheme.onSecondaryContainer,
                                    )
                                }
                                TerminalOverflowMenu(
                                    expanded = showOverflowMenu,
                                    onDismissRequest = { showOverflowMenu = false },
                                    onNewWindow = {
                                        showOverflowMenu = false
                                        viewModel.createNewWindow()
                                    },
                                    onSettings = {
                                        showOverflowMenu = false
                                        viewModel.setShowSettings(true)
                                        viewModel.setIsImeVisible(false)
                                    },
                                )
                            }
                        }
                    }
                }
            }
            if (displayState == DisplayState.Normal) {
                Box(modifier = Modifier.fillMaxSize()) {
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

@Composable
private fun OverflowMenuItem(@StringRes textResId: Int, icon: ImageVector, onClick: () -> Unit) {
    DropdownMenuItem(
        text = {
            Text(
                stringResource(textResId),
                style =
                    MaterialTheme.typography.bodyLarge.copy(
                        color = MaterialTheme.colorScheme.onSurface
                    ),
            )
        },
        leadingIcon = {
            Icon(icon, contentDescription = null, tint = MaterialTheme.colorScheme.onSurface)
        },
        onClick = onClick,
    )
}

@Composable
private fun TerminalOverflowMenu(
    expanded: Boolean,
    onDismissRequest: () -> Unit,
    onNewWindow: () -> Unit,
    onSettings: () -> Unit,
) {
    DropdownMenu(
        expanded = expanded,
        onDismissRequest = onDismissRequest,
        modifier =
            Modifier.width(MENU_OVERFLOW_WIDTH)
                .clip(RoundedCornerShape(MENU_OVERFLOW_CORNER_RADIUS))
                .systemGestureExclusion(),
        properties = PopupProperties(clippingEnabled = false, focusable = true),
        shape = RoundedCornerShape(MENU_OVERFLOW_CORNER_RADIUS),
        containerColor = MaterialTheme.colorScheme.surfaceVariant,
        tonalElevation = MENU_OVERFLOW_ELEVATION,
    ) {
        OverflowMenuItem(
            textResId = R.string.menu_new_window,
            icon = Icons.Default.OpenInNew,
            onClick = onNewWindow,
        )
        OverflowMenuItem(
            textResId = R.string.settings_title,
            icon = Icons.Default.Settings,
            onClick = onSettings,
        )
    }
}

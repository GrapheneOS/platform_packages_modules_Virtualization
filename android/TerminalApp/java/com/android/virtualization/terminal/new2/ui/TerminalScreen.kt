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

import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.systemGestureExclusion
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.KeyboardArrowDown
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SecondaryScrollableTabRow
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRowDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.TerminalView
import com.android.virtualization.terminal.new2.core.ShortcutHandler
import com.android.virtualization.terminal.new2.core.TerminalAddress
import com.android.virtualization.terminal.new2.core.TerminalSession
import com.android.virtualization.terminal.new2.core.TtydView
import com.android.virtualization.terminal.new2.core.VmController
import com.android.virtualization.terminal.new2.ui.main.MainViewModel
import com.android.virtualization.terminal.new2.ui.main.TerminalUiState
import com.android.virtualization.terminal.new2.ui.main.TerminalViewModel

val TAB_BAR_HEIGHT = 50.dp

/**
 * The absolute non-compressed display width constraint for each terminal tab. Controlled
 * dynamically by secondary scroll rows when multi-tab limits exceed parent bounds.
 */
private val TAB_WIDTH = 150.dp

/** The fixed interactive hit bounding box width for the persistent trailing Add Tab (+) action. */
private val BTN_ADD_WIDTH = 48.dp

/** The bounding box width for the trailing all-tabs dropdown (▼) action button. */
private val BTN_DROPDOWN_WIDTH = 32.dp

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TerminalTabBar(
    tabs: List<TerminalSession>,
    selectedTabId: String?,
    onTabSelected: (String) -> Unit,
    // TODO(b/497723624): When a tab is closed, automatically select the tab immediately to its
    // left.
    // If there is no tab to the left, select the tab immediately to its right.
    onTabClosed: (String) -> Unit,
    onAddTab: () -> Unit,
    modifier: Modifier = Modifier,
) {
    var showBottomSheet by remember { mutableStateOf(false) }

    // Component B: Container wrapping Component A (tabs) and the Add Tab (+) button.
    // External modifier (weight(1f, fill=false)) is combined here.
    BoxWithConstraints(modifier = modifier) {
        val maxAvailableWidth = maxWidth

        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier.wrapContentWidth(Alignment.Start)
                    .height(TAB_BAR_HEIGHT)
                    .background(MaterialTheme.colorScheme.surface),
        ) {
            if (tabs.isEmpty()) {
                return@Row
            }

            key(tabs.size) {
                val selectedTabIndex = tabs.indexOfFirst { it.id == selectedTabId }.coerceAtLeast(0)
                val exactTabsWidth = TAB_WIDTH * tabs.size
                val addButtonWidth = BTN_ADD_WIDTH
                val dropDownButtonWidth = if (tabs.size >= 4) BTN_DROPDOWN_WIDTH else 0.dp
                val totalNeededWidth = exactTabsWidth + addButtonWidth + dropDownButtonWidth

                // TODO(b/497723622): Add soft horizontal fading gradients (fading edges) to the
                // left and right sides of this scrollable tab row area so that scrolling tabs do
                // not
                // appear abruptly clipped.
                // Component A: Horizontal scrollable tab row.
                // If total needed width fits inside available constraints, strictly pin the exact
                // width
                // so that the (+) button stays perfectly attached without any gaps.
                // Otherwise, fill remaining parent space and trigger smooth horizontal scrolling.
                val tabRowModifier =
                    if (totalNeededWidth <= maxAvailableWidth) {
                        Modifier.width(exactTabsWidth)
                    } else {
                        Modifier.weight(1f)
                    }

                SecondaryScrollableTabRow(
                    selectedTabIndex = selectedTabIndex,
                    modifier = tabRowModifier,
                    edgePadding = 0.dp,
                    containerColor = Color.Transparent,
                    indicator = {
                        if (selectedTabId != null) {
                            TabRowDefaults.SecondaryIndicator(
                                Modifier.tabIndicatorOffset(selectedTabIndex)
                            )
                        }
                    },
                    divider = {},
                ) {
                    tabs.forEachIndexed { index, tab ->
                        val tabViewModel: TerminalViewModel = viewModel(key = tab.id)
                        val isSelected = tab.id == selectedTabId
                        val isNextSelected =
                            if (index < tabs.lastIndex) {
                                tabs[index + 1].id == selectedTabId
                            } else {
                                false
                            }
                        TerminalTab(
                            tab = tab,
                            selected = isSelected,
                            showSeparator = !isSelected && !isNextSelected,
                            onTabSelected = { onTabSelected(tab.id) },
                            onTabClosed = { onTabClosed(tab.id) },
                            tabViewModel = tabViewModel,
                        )
                    }
                }

                IconButton(onClick = onAddTab, modifier = Modifier.systemGestureExclusion()) {
                    Icon(
                        imageVector = Icons.Default.Add,
                        contentDescription = stringResource(R.string.terminal_hint_btn_add_tab),
                        modifier = Modifier.size(24.dp),
                    )
                }
            }

            // TODO(b/497723621): Replace this keyboard arrow button with a permanent button
            // displaying the total count of active tabs, and make it always visible regardless of
            // tab count.
            if (tabs.size >= 4) {
                IconButton(
                    onClick = { showBottomSheet = true },
                    modifier = Modifier.systemGestureExclusion().padding(horizontal = 4.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.KeyboardArrowDown,
                        contentDescription = "Show all tabs",
                        modifier = Modifier.size(24.dp),
                    )
                }
            }
        }
    }

    // 3. Bottom Sheet for vertical tab list
    TerminalListBottomSheet(
        showBottomSheet = showBottomSheet,
        onDismissRequest = { showBottomSheet = false },
        tabs = tabs,
        selectedTabId = selectedTabId,
        onTabSelected = onTabSelected,
        onTabClosed = { closedTabId ->
            onTabClosed(closedTabId)
            if (tabs.size <= 1) {
                showBottomSheet = false
            }
        },
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TerminalListBottomSheet(
    showBottomSheet: Boolean,
    onDismissRequest: () -> Unit,
    tabs: List<TerminalSession>,
    selectedTabId: String?,
    onTabSelected: (String) -> Unit,
    onTabClosed: (String) -> Unit,
) {
    if (!showBottomSheet) return

    ModalBottomSheet(
        onDismissRequest = onDismissRequest,
        sheetState = rememberModalBottomSheetState(),
    ) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(bottom = 32.dp, start = 16.dp, end = 16.dp)
        ) {
            Text(
                text = stringResource(R.string.terminal_title_tab_list),
                style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.padding(bottom = 16.dp),
            )
            LazyColumn {
                items(items = tabs, key = { it.id }) { tab ->
                    val tabViewModel: TerminalViewModel = viewModel(key = tab.id)
                    val title by tabViewModel.title.collectAsStateWithLifecycle()
                    val isSelected = tab.id == selectedTabId

                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier =
                            Modifier.fillMaxWidth()
                                .background(
                                    if (isSelected) MaterialTheme.colorScheme.surfaceVariant
                                    else Color.Transparent
                                )
                                .clickable {
                                    onTabSelected(tab.id)
                                    onDismissRequest()
                                }
                                .padding(vertical = 12.dp, horizontal = 8.dp),
                    ) {
                        Text(
                            text = title,
                            modifier = Modifier.weight(1f),
                            style =
                                if (isSelected) MaterialTheme.typography.bodyLarge
                                else MaterialTheme.typography.bodyMedium,
                        )
                        IconButton(
                            onClick = {
                                tabViewModel.terminalClose()
                                onTabClosed(tab.id)
                            },
                            modifier = Modifier.size(24.dp),
                        ) {
                            Icon(
                                imageVector = Icons.Default.Close,
                                contentDescription = "Close tab",
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun TerminalTab(
    tab: TerminalSession,
    selected: Boolean,
    showSeparator: Boolean,
    onTabSelected: () -> Unit,
    onTabClosed: () -> Unit,
    tabViewModel: TerminalViewModel,
) {
    var showCloseDialog by remember { mutableStateOf(false) }
    val title by tabViewModel.title.collectAsStateWithLifecycle()
    val separatorColor = MaterialTheme.colorScheme.outlineVariant

    // TODO(b/497723620): In desktop windowing mode, automatically close the tab immediately
    // without showing this confirmation dialog.
    if (showCloseDialog) {
        AlertDialog(
            onDismissRequest = { showCloseDialog = false },
            title = { Text(stringResource(R.string.terminal_dlg_title_close_tab)) },
            text = { Text(stringResource(R.string.terminal_dlg_message_close_tab)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        tabViewModel.terminalClose()
                        onTabClosed()
                        showCloseDialog = false
                    }
                ) {
                    Text(stringResource(R.string.terminal_dlg_btn_close))
                }
            },
            dismissButton = {
                TextButton(onClick = { showCloseDialog = false }) {
                    Text(stringResource(android.R.string.cancel))
                }
            },
        )
    }

    Tab(
        selected = selected,
        onClick = onTabSelected,
        modifier =
            Modifier.systemGestureExclusion().width(TAB_WIDTH).drawWithContent {
                drawContent()
                if (showSeparator) {
                    drawLine(
                        color = separatorColor,
                        start = Offset(x = size.width, y = 12.dp.toPx()),
                        end = Offset(x = size.width, y = size.height - 12.dp.toPx()),
                        strokeWidth = 1.dp.toPx(),
                    )
                }
            },
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier =
                Modifier.fillMaxHeight()
                    .background(
                        if (selected) MaterialTheme.colorScheme.surfaceVariant
                        else Color.Transparent
                    )
                    .padding(horizontal = 8.dp, vertical = 12.dp),
        ) {
            Text(
                text = title,
                maxLines = 1,
                modifier =
                    Modifier.weight(1f)
                        .graphicsLayer { alpha = 0.99f }
                        .drawWithContent {
                            drawContent()
                            drawRect(
                                brush =
                                    Brush.horizontalGradient(
                                        0.8f to Color.Black,
                                        1f to Color.Transparent,
                                    ),
                                blendMode = BlendMode.DstIn,
                            )
                        },
            )
            // Show close button only on the selected tab
            // TODO(b/497723623): Dynamically determine whether to show the active Close (X) button
            // even on unselected tabs based on desktop windowing state or hover interactions.
            if (selected) {
                IconButton(
                    onClick = { showCloseDialog = true },
                    modifier = Modifier.size(24.dp).padding(start = 4.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = stringResource(R.string.terminal_hint_btn_close_tab),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TerminalScreen(terminalAddress: TerminalAddress, tabId: String, mainViewModel: MainViewModel) {
    val terminalViewModel: TerminalViewModel = viewModel(key = tabId)
    val terminalUiState by terminalViewModel.uiState.collectAsStateWithLifecycle()
    val useVirtioConsole by VmController.useVirtioConsole.collectAsStateWithLifecycle()
    val localContext = LocalContext.current
    val terminalView: TerminalView =
        remember(terminalAddress, tabId, useVirtioConsole, localContext) {
            val view =
                if (useVirtioConsole) {
                    terminalViewModel.getOrCreateConsoleView()
                } else {
                    terminalViewModel.getOrCreateTtydView(tabId, terminalAddress)
                }
            if (view is TtydView) {
                /**
                 * Separation of Concerns: TtydView detects physical shortcut combinations
                 * synchronously but lacks Activity access (due to detached WindowContext
                 * embedding). This root UI screen layer bridges the raw key event to
                 * ShortcutHandler.dispatch using the fully capable LocalContext ComponentActivity.
                 */
                view.onShortcutDetected = { event ->
                    (localContext as? ComponentActivity)?.let { activity ->
                        ShortcutHandler.dispatch(activity, event)
                    }
                }
            }

            view
        }

    val storedImeVisibility by mainViewModel.isImeVisible.collectAsStateWithLifecycle()
    val hasPhysicalKeyboard by mainViewModel.hasPhysicalKeyboard.collectAsStateWithLifecycle()
    val isWindowImeVisible = WindowInsets.isImeVisible
    // isFocused is used to track whether this tab is currently active and focused.
    // This is necessary to gate IME visibility synchronization; only the focused tab
    // should update the global IME state to avoid infinite loops and race conditions
    // during tab switching.
    var isFocused by remember { mutableStateOf(false) }

    var toggledKeys by remember { mutableStateOf(setOf<ExtraKey>()) }
    val resetToggledKeys = {
        if (toggledKeys.isNotEmpty()) {
            toggledKeys = emptySet()
            terminalView.disableCtrlKey()
        }
    }

    // 1. Sync ViewModel state to UI (Show/Hide Keyboard)
    LaunchedEffect(tabId, storedImeVisibility, terminalUiState) {
        if (terminalUiState is TerminalUiState.Ready) {
            terminalView.post {
                terminalView.requestFocus()
                if (storedImeVisibility) {
                    terminalView.showSoftInput()
                } else {
                    terminalView.hideSoftInput()
                }
            }
        }
    }

    ImeAwareContainer(
        isFocused = isFocused,
        hasPhysicalKeyboard = hasPhysicalKeyboard,
        isImeRequested = storedImeVisibility,
        onImeVisibilityChanged = { visible ->
            if (storedImeVisibility != visible) {
                mainViewModel.setIsImeVisible(visible)
            }
        },
        toggledKeys = toggledKeys,
        onKeyAction = { key, action ->
            if (TOGGLEABLE_KEYS.contains(key)) {
                if (action == KeyEvent.ACTION_DOWN) {
                    if (toggledKeys.contains(key)) {
                        toggledKeys = toggledKeys - key
                        if (key == ExtraKey.CTRL) {
                            terminalView.disableCtrlKey()
                        }
                    } else {
                        toggledKeys = toggledKeys + key
                        if (key == ExtraKey.CTRL) {
                            terminalView.mapCtrlKey()
                            terminalView.enableCtrlKey()
                        }
                    }
                }
            } else {
                // Many terminal emulators send esc for alt for historical reason. We should
                // do the same.
                if (toggledKeys.contains(ExtraKey.ALT)) {
                    terminalView.dispatchKeyEvent(KeyEvent(action, KeyEvent.KEYCODE_ESCAPE))
                }

                key.keyCode?.let { terminalView.dispatchKeyEvent(KeyEvent(action, it)) }
                if (action == KeyEvent.ACTION_UP) {
                    resetToggledKeys()
                }
            }
        },
    ) { stablePadding ->
        Box(
            modifier = Modifier.fillMaxSize().padding(bottom = stablePadding),
            contentAlignment = Alignment.Center,
        ) {
            when (terminalUiState) {
                is TerminalUiState.Ready -> {
                    key(tabId) {
                        DisposableEffect(terminalView) {
                            terminalView.onResume()
                            terminalView.onKeyProcessed = { resetToggledKeys() }
                            onDispose {
                                terminalView.onPause()
                                terminalView.onKeyProcessed = null
                            }
                        }
                        AndroidView(
                            factory = {
                                terminalView.apply {
                                    setOnFocusChangeListener { _, hasFocus ->
                                        isFocused = hasFocus
                                        if (hasFocus) {
                                            terminalView.showSoftInput()
                                        } else {
                                            resetToggledKeys()
                                        }
                                    }
                                    post { requestFocus() }
                                }
                            }
                        )
                    }
                }
                is TerminalUiState.Connecting -> {
                    Column(
                        modifier = Modifier.fillMaxSize(),
                        verticalArrangement = Arrangement.Center,
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        CircularProgressIndicator()
                        Spacer(modifier = Modifier.height(16.dp))
                        Text(text = stringResource(R.string.terminal_message_connecting))
                    }
                }
                is TerminalUiState.Disconnected -> {
                    Text(text = stringResource(R.string.terminal_message_disconnected))
                }
                else -> {
                    Column(
                        modifier = Modifier.fillMaxSize(),
                        verticalArrangement = Arrangement.Center,
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        CircularProgressIndicator()
                        Spacer(modifier = Modifier.height(16.dp))
                        Text(text = stringResource(R.string.terminal_message_initializing))
                    }
                }
            }
        }
    }
}

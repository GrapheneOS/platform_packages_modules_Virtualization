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

import android.graphics.Color as AndroidGraphicsColor
import android.view.KeyEvent
import androidx.activity.ComponentActivity
import androidx.annotation.VisibleForTesting
import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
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
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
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
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.TerminalView
import com.android.virtualization.terminal.new2.core.ShortcutHandler
import com.android.virtualization.terminal.new2.core.TerminalAddress
import com.android.virtualization.terminal.new2.core.TerminalSession
import com.android.virtualization.terminal.new2.core.TerminalTheme
import com.android.virtualization.terminal.new2.core.TtydView
import com.android.virtualization.terminal.new2.core.VmController
import com.android.virtualization.terminal.new2.ui.main.MainViewModel
import com.android.virtualization.terminal.new2.ui.main.TerminalUiState
import com.android.virtualization.terminal.new2.ui.main.TerminalViewModel
import com.android.virtualization.terminal.new2.ui.main.ThemeViewModel
import kotlinx.coroutines.yield

val TAB_BAR_HEIGHT = 50.dp

/** The maximum non-compressed display width constraint for each terminal tab. */
@VisibleForTesting internal val MAX_TAB_WIDTH = 150.dp

/** The minimal compressed display width constraint enforced before avoiding scrolls. */
@VisibleForTesting internal val MIN_TAB_WIDTH = 90.dp

/** The fixed interactive hit bounding box width for the persistent trailing Add Tab (+) action. */
@VisibleForTesting internal val BTN_ADD_WIDTH = 48.dp

/** The bounding box width for the trailing all-tabs dropdown (▼) action button. */
@VisibleForTesting internal val BTN_DROPDOWN_WIDTH = 32.dp

/**
 * Height constraint strictly enforced across all persistent multi-tabs and companion functional
 * buttons to allocate an unclipped interactive title window drag hit margin.
 */
private val TAB_HEIGHT = 34.dp

/**
 * Standard boundary and corner rounding radius explicitly bounding inter-tab adjoining fillet
 * elements.
 */
private val TAB_FILLET_RADIUS = 12.dp

/** Vertical non-intrusive height constraint bounding inter-tab visual separators. */
private val TAB_SEPARATOR_HEIGHT = 14.dp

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

    val themeViewModel: ThemeViewModel = viewModel()
    val currentTheme by themeViewModel.currentTheme.collectAsStateWithLifecycle()

    val themeColors =
        rememberAnimatedTerminalThemeColors(
            currentTheme = currentTheme,
            isDarkTheme = isSystemInDarkTheme(),
        )
    val activeTabBg = themeColors.background
    val activeTabFg = themeColors.foreground

    // Component B: Container wrapping Component A (tabs) and the Add Tab (+) button.
    // External modifier (weight(1f, fill=false)) is combined here.
    BoxWithConstraints(modifier = modifier) {
        val maxAvailableWidth = maxWidth

        val scrollState = rememberScrollState()
        var previousTabsSize by remember { mutableStateOf(tabs.size) }

        LaunchedEffect(tabs.size) {
            if (tabs.size > previousTabsSize) {
                // Yield to allow the layout engine to measure new multi-tab children widths and
                // update maxValue
                yield()
                scrollState.animateScrollTo(scrollState.maxValue)
            }
            previousTabsSize = tabs.size
        }

        Row(
            verticalAlignment = Alignment.Bottom,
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
                val dropDownButtonWidth = if (tabs.size >= 4) BTN_DROPDOWN_WIDTH else 0.dp

                // TODO(b/522513316): Support compressing tabs further down to 52.dp and display
                // a hover tooltip with exact full titles and live terminal previews when hover
                // is active.
                val tabWidth =
                    calculateDynamicTabWidth(
                        tabsCount = tabs.size,
                        maxAvailableWidth = maxAvailableWidth,
                        addButtonWidth = BTN_ADD_WIDTH,
                        dropDownButtonWidth = dropDownButtonWidth,
                        filletRadius = TAB_FILLET_RADIUS,
                        maxTabWidth = MAX_TAB_WIDTH,
                        minTabWidth = MIN_TAB_WIDTH,
                    )

                val exactTabsWidth = tabWidth * tabs.size
                val totalFilletBoxesWidth = TAB_FILLET_RADIUS * (tabs.size + 1)
                val totalNeededTabsAreaWidth = exactTabsWidth + totalFilletBoxesWidth

                val tabRowModifier =
                    if (
                        totalNeededTabsAreaWidth <=
                            (maxAvailableWidth - BTN_ADD_WIDTH - dropDownButtonWidth)
                    ) {
                        Modifier.width(totalNeededTabsAreaWidth)
                    } else {
                        Modifier.weight(1f, fill = false)
                    }

                val showLeftFade by remember { derivedStateOf { scrollState.value > 0 } }
                val showRightFade by remember {
                    derivedStateOf { scrollState.value < scrollState.maxValue }
                }

                // The Pure Native Scroll Wrapper: Apply multi-stop DstIn fading gradients directly
                // onto this
                // container. Since both the active multi-tabs AND the Trailing Right Fillet live
                // inside this
                // horizontal scrolling Row, they move in perfect 1:1 structural unison and dissolve
                // simultaneously!
                Row(
                    verticalAlignment = Alignment.Bottom,
                    modifier =
                        tabRowModifier
                            .graphicsLayer { alpha = 0.99f }
                            .drawWithContent {
                                drawContent()

                                val fadeWidth = 32.dp.toPx()
                                val totalWidth = size.width

                                if (totalWidth > fadeWidth * 2) {
                                    // Left fading edge (Instant smooth mask)
                                    if (showLeftFade) {
                                        drawRect(
                                            brush =
                                                Brush.horizontalGradient(
                                                    0.0f to Color.Transparent,
                                                    1.0f to Color.Black,
                                                    startX = 0f,
                                                    endX = fadeWidth,
                                                ),
                                            blendMode = BlendMode.DstIn,
                                        )
                                    }

                                    // Right fading edge (Instant smooth mask)
                                    if (showRightFade) {
                                        drawRect(
                                            brush =
                                                Brush.horizontalGradient(
                                                    0.0f to Color.Black,
                                                    1.0f to Color.Transparent,
                                                    startX = totalWidth - fadeWidth,
                                                    endX = totalWidth,
                                                ),
                                            blendMode = BlendMode.DstIn,
                                        )
                                    }
                                }
                            }
                            .horizontalScroll(scrollState),
                ) {
                    tabs.forEachIndexed { index, tab ->
                        val tabViewModel: TerminalViewModel = viewModel(key = tab.id)
                        val isSelected = tab.id == selectedTabId

                        // Guarantee a permanent leading anchor box for the very first tab
                        // so that if Tab 0 is active, its left fillet cleanly touches the far left
                        // edge.
                        if (index == 0) {
                            Box(
                                modifier = Modifier.width(TAB_FILLET_RADIUS).height(TAB_HEIGHT),
                                contentAlignment = Alignment.BottomStart,
                            ) {
                                if (isSelected) {
                                    ActiveTabLeftFillet(activeBg = activeTabBg)
                                }
                            }
                        }

                        // 2) Main Tab Composable (tabWidth)
                        TerminalTab(
                            tab = tab,
                            selected = isSelected,
                            tabWidth = tabWidth,
                            activeBg = activeTabBg,
                            activeFg = activeTabFg,
                            onTabSelected = { onTabSelected(tab.id) },
                            onTabClosed = { onTabClosed(tab.id) },
                            tabViewModel = tabViewModel,
                        )

                        // 3) Inter-Tab Box (12.dp)
                        if (index < tabs.lastIndex) {
                            val isCurrentActive = isSelected
                            val isNextActive = tabs[index + 1].id == selectedTabId

                            Box(
                                modifier = Modifier.width(TAB_FILLET_RADIUS).height(TAB_HEIGHT),
                                contentAlignment = Alignment.Center,
                            ) {
                                when {
                                    isCurrentActive -> ActiveTabRightFillet(activeBg = activeTabBg)
                                    isNextActive -> ActiveTabLeftFillet(activeBg = activeTabBg)
                                    else -> {
                                        Box(
                                            modifier =
                                                Modifier.height(TAB_SEPARATOR_HEIGHT)
                                                    .width(1.dp)
                                                    .background(
                                                        MaterialTheme.colorScheme.outlineVariant
                                                    )
                                        )
                                    }
                                }
                            }
                        }
                    }

                    // 4) Trailing Right Anchor Box (TAB_FILLET_RADIUS): Native part of the
                    // scrolling Row!
                    // If the absolute last tab is currently active, render its trailing Right
                    // Fillet here.
                    // Otherwise, remain a pure spacing boundary so scrolling tabs do not touch the
                    // Add button.
                    Box(
                        modifier = Modifier.width(TAB_FILLET_RADIUS).height(TAB_HEIGHT),
                        contentAlignment = Alignment.BottomStart,
                    ) {
                        if (selectedTabIndex == tabs.lastIndex && tabs.isNotEmpty()) {
                            ActiveTabRightFillet(activeBg = activeTabBg)
                        }
                    }
                }

                val addButtonShape =
                    if (selectedTabIndex == tabs.lastIndex && tabs.isNotEmpty()) {
                        RoundedCornerShape(
                            topStart = 8.dp,
                            topEnd = 8.dp,
                            bottomStart = 12.dp,
                            bottomEnd = 0.dp,
                        )
                    } else {
                        RoundedCornerShape(8.dp)
                    }

                IconButton(
                    onClick = onAddTab,
                    modifier =
                        Modifier.height(TAB_HEIGHT)
                            .background(MaterialTheme.colorScheme.surface, addButtonShape)
                            .clip(addButtonShape)
                            .systemGestureExclusion(),
                ) {
                    Icon(
                        imageVector = Icons.Default.Add,
                        contentDescription = stringResource(R.string.terminal_hint_btn_add_tab),
                        modifier = Modifier.size(20.dp),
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
    tabWidth: Dp,
    activeBg: Color,
    activeFg: Color,
    onTabSelected: () -> Unit,
    onTabClosed: () -> Unit,
    tabViewModel: TerminalViewModel,
) {
    var showCloseDialog by remember { mutableStateOf(false) }
    val title by tabViewModel.title.collectAsStateWithLifecycle()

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

    val tabShape =
        if (selected) {
            RoundedCornerShape(
                topStart = 12.dp,
                topEnd = 12.dp,
                bottomStart = 0.dp,
                bottomEnd = 0.dp,
            )
        } else {
            RoundedCornerShape(8.dp)
        }

    Tab(
        selected = selected,
        onClick = onTabSelected,
        modifier =
            Modifier.systemGestureExclusion()
                .width(tabWidth)
                .height(TAB_HEIGHT)
                .background(
                    if (selected) activeBg else MaterialTheme.colorScheme.surface,
                    shape = tabShape,
                )
                .clip(tabShape),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.fillMaxSize().padding(horizontal = 8.dp, vertical = 2.dp),
        ) {
            Text(
                text = title,
                color = if (selected) activeFg else MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                style = MaterialTheme.typography.bodyMedium,
                modifier =
                    Modifier.weight(1f)
                        .padding(horizontal = 4.dp, vertical = 2.dp)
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
                    modifier = Modifier.size(20.dp).padding(start = 2.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = stringResource(R.string.terminal_hint_btn_close_tab),
                        tint = activeFg.copy(alpha = 0.8f),
                    )
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TerminalScreen(terminalAddress: TerminalAddress, tabId: String, mainViewModel: MainViewModel) {
    val themeViewModel: ThemeViewModel = viewModel()
    val currentTheme by themeViewModel.currentTheme.collectAsStateWithLifecycle()

    val themeColors =
        rememberAnimatedTerminalThemeColors(
            currentTheme = currentTheme,
            isDarkTheme = isSystemInDarkTheme(),
        )
    val activeBg = themeColors.background
    val activeFg = themeColors.foreground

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
            modifier = Modifier.fillMaxSize().background(activeBg).padding(bottom = stablePadding),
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
                        CircularProgressIndicator(color = activeFg)
                        Spacer(modifier = Modifier.height(16.dp))
                        Text(
                            text = stringResource(R.string.terminal_message_connecting),
                            color = activeFg,
                        )
                    }
                }
                is TerminalUiState.Disconnected -> {
                    Text(
                        text = stringResource(R.string.terminal_message_disconnected),
                        color = activeFg,
                    )
                }
                else -> {
                    Column(
                        modifier = Modifier.fillMaxSize(),
                        verticalArrangement = Arrangement.Center,
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        CircularProgressIndicator(color = activeFg)
                        Spacer(modifier = Modifier.height(16.dp))
                        Text(
                            text = stringResource(R.string.terminal_message_initializing),
                            color = activeFg,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ActiveTabLeftFillet(activeBg: Color) {
    Box(
        modifier = Modifier.width(TAB_FILLET_RADIUS).height(TAB_HEIGHT),
        contentAlignment = Alignment.BottomStart,
    ) {
        Box(
            modifier =
                Modifier.size(TAB_FILLET_RADIUS)
                    .background(activeBg)
                    .background(
                        MaterialTheme.colorScheme.surface,
                        RoundedCornerShape(bottomEnd = TAB_FILLET_RADIUS),
                    )
        )
    }
}

@Composable
private fun ActiveTabRightFillet(activeBg: Color) {
    Box(
        modifier = Modifier.width(TAB_FILLET_RADIUS).height(TAB_HEIGHT),
        contentAlignment = Alignment.BottomEnd,
    ) {
        Box(
            modifier =
                Modifier.size(TAB_FILLET_RADIUS)
                    .background(activeBg)
                    .background(
                        MaterialTheme.colorScheme.surface,
                        RoundedCornerShape(bottomStart = TAB_FILLET_RADIUS),
                    )
        )
    }
}

/**
 * Calculates the exact compressed display width for individual interactive terminal tabs.
 *
 * Mathematical Layout Derivation:
 * 1. Subtract persistent companion action buttons (Add Tab, All-Tabs Dropdown) from the overall
 *    available screen constraint.
 * 2. Accommodate adjoining inter-tab fillets (`TAB_FILLET_RADIUS` boundary). For `N` instantiated
 *    tabs, the layout unconditionally reserves exactly `N + 1` bounding fillet boxes:
 *     - 1 Leading Anchor Fillet Box on the absolute left edge.
 *     - (N - 1) Inter-Tab Adjoining Fillet Boxes.
 *     - 1 Trailing Anchor Fillet Box preceding the Add Tab button.
 * 3. The remaining pure space (`availablePureTabsWidth`) is evenly partitioned across the `N`
 *    active tabs.
 * 4. The final partitioned dimension is strictly bounded within the authorized layout parameters
 *    (`minTabWidth` to `maxTabWidth`).
 */
@VisibleForTesting
internal fun calculateDynamicTabWidth(
    tabsCount: Int,
    maxAvailableWidth: Dp,
    addButtonWidth: Dp,
    dropDownButtonWidth: Dp,
    filletRadius: Dp,
    maxTabWidth: Dp,
    minTabWidth: Dp,
): Dp {
    if (tabsCount == 0) return maxTabWidth
    val availableTabsAreaWidth = maxAvailableWidth - addButtonWidth - dropDownButtonWidth
    val totalFilletBoxesWidth = filletRadius * (tabsCount + 1)
    val availablePureTabsWidth = availableTabsAreaWidth - totalFilletBoxesWidth
    val targetTabWidth = availablePureTabsWidth / tabsCount
    return targetTabWidth.coerceIn(minTabWidth, maxTabWidth)
}

/**
 * Cohesive data container mapping fully resolved Composable Terminal foreground and background
 * colors.
 */
internal data class TerminalThemeColors(val background: Color, val foreground: Color)

/**
 * Resolves, parses, and seamlessly animates unified active Terminal theme color attributes.
 * Combines safe hex string graphics parsing, standard dark mode defaults (`Color.Black`,
 * `Color.White`), and crossfade color animations into a single unified truth generator.
 */
@Composable
internal fun rememberAnimatedTerminalThemeColors(
    currentTheme: TerminalTheme?,
    isDarkTheme: Boolean = isSystemInDarkTheme(),
): TerminalThemeColors {
    val defaultBg = if (isDarkTheme) Color.Black else Color.White
    val defaultFg = if (isDarkTheme) Color.White else Color.Black

    val targetBg =
        remember(currentTheme, isDarkTheme) {
            currentTheme?.background?.let {
                runCatching { Color(AndroidGraphicsColor.parseColor(it)) }.getOrNull()
            } ?: defaultBg
        }

    val targetFg =
        remember(currentTheme, isDarkTheme) {
            currentTheme?.foreground?.let {
                runCatching { Color(AndroidGraphicsColor.parseColor(it)) }.getOrNull()
            } ?: defaultFg
        }

    val animatedBg by animateColorAsState(targetValue = targetBg, label = "terminalBgAnimation")
    val animatedFg by animateColorAsState(targetValue = targetFg, label = "terminalFgAnimation")

    return remember(animatedBg, animatedFg) {
        TerminalThemeColors(background = animatedBg, foreground = animatedFg)
    }
}

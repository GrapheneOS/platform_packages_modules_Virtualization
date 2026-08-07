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

package com.android.virtualization.terminal.new2.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Drawable
import android.os.Bundle
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.android.virtualization.terminal.LinuxVmManager
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.new2.core.CommandValidator
import com.android.virtualization.terminal.new2.core.InstallState
import com.android.virtualization.terminal.new2.core.Installer
import com.android.virtualization.terminal.new2.core.TerminalSessionRepository

class TerminalIntentActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val intentData = intent.data
        if (
            intentData == null ||
                intent.action != Intent.ACTION_VIEW ||
                intentData.host != LinuxVmManager.HOST_START
        ) {
            finish()
            return
        }

        val cmd = intentData.getQueryParameter(LinuxVmManager.PARAM_CMD) ?: ""
        if (cmd.isEmpty()) {
            finish()
            return
        }

        val isSafe = CommandValidator.isSafe(cmd)

        // Retrieve referrer app info
        val referrerApp = referrer?.toString()

        val isInstalled = Installer.installState.value is InstallState.Installed

        setContent {
            MaterialTheme {
                if (isSafe) {
                    TerminalIntentDialog(
                        command = cmd,
                        sourceApp = referrerApp,
                        isInstalled = isInstalled,
                        isDeepLink = intentData.scheme == LinuxVmManager.SCHEME,
                        onConfirm = {
                            launchMainActivity(cmd, referrerApp)
                            finish()
                        },
                        onDismiss = { finish() },
                    )
                } else {
                    TerminalBlockedDialog(
                        command = cmd,
                        sourceApp = referrerApp,
                        isDeepLink = intentData.scheme == LinuxVmManager.SCHEME,
                        onDismiss = { finish() },
                    )
                }
            }
        }
    }

    private fun launchMainActivity(cmd: String, referrerApp: String?) {
        Log.d(TAG, "launchMainActivity: cmd=$cmd")
        // Generate a one-time security token to verify this intent was approved by the user.
        // This token will be consumed and verified in MainActivity.enrichIntent().
        val token = TerminalSessionRepository.generateAndRegisterToken()
        val nextIntent =
            Intent(this, MainActivity::class.java).apply {
                action = Intent.ACTION_VIEW
                putExtra(
                    MainActivity.EXTRA_CONFIG_PATH,
                    intent.getStringExtra(MainActivity.EXTRA_CONFIG_PATH),
                )
                putExtra(MainActivity.EXTRA_REFERRER_APP, referrerApp)
                // Explicitly flag this as an approved command from the warning activity
                putExtra(EXTRA_APPROVED_COMMAND, cmd)
                putExtra(EXTRA_COMMAND_TOKEN, token)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            }
        startActivity(nextIntent)
    }

    companion object {
        private const val TAG = "TerminalIntentActivity"
        const val EXTRA_APPROVED_COMMAND =
            "com.android.virtualization.terminal.EXTRA_APPROVED_COMMAND"
        const val EXTRA_COMMAND_TOKEN = "com.android.virtualization.terminal.EXTRA_COMMAND_TOKEN"
    }
}

@Composable
private fun rememberAppInfo(packageName: String?, isDeepLink: Boolean): Pair<String, Drawable?> {
    val context = LocalContext.current
    if (packageName == null) {
        val defaultName =
            if (isDeepLink) {
                stringResource(R.string.security_warning_deep_link)
            } else {
                stringResource(R.string.security_warning_unknown_app)
            }
        return defaultName to null
    }
    val purePackageName =
        if (packageName.startsWith("android-app://")) {
            packageName.substringAfter("android-app://")
        } else {
            packageName
        }
    return remember(purePackageName) {
        try {
            val pm = context.packageManager
            val appInfo = pm.getApplicationInfo(purePackageName, 0)
            val label = pm.getApplicationLabel(appInfo).toString()
            val icon = pm.getApplicationIcon(appInfo)
            label to icon
        } catch (e: Exception) {
            purePackageName to null
        }
    }
}

@Composable
private fun TerminalIntentDialog(
    command: String,
    sourceApp: String?,
    isInstalled: Boolean,
    isDeepLink: Boolean,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.security_warning_title)) },
        text = {
            Column {
                Text(stringResource(R.string.security_warning_message))

                val (appName, appIcon) = rememberAppInfo(sourceApp, isDeepLink)
                Spacer(modifier = Modifier.height(12.dp))
                Text(
                    stringResource(R.string.security_warning_requesting_app),
                    style = MaterialTheme.typography.titleSmall,
                )
                Spacer(modifier = Modifier.height(4.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (appIcon != null) {
                        AndroidView(
                            factory = { ctx ->
                                android.widget.ImageView(ctx).apply { setImageDrawable(appIcon) }
                            },
                            modifier = Modifier.size(24.dp),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                    }
                    Text(appName, style = MaterialTheme.typography.bodyMedium)
                }

                if (!isInstalled) {
                    Spacer(modifier = Modifier.height(12.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(
                            imageVector = Icons.Default.Warning,
                            contentDescription =
                                stringResource(R.string.security_warning_icon_desc),
                            tint = MaterialTheme.colorScheme.secondary,
                            modifier = Modifier.size(20.dp),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = stringResource(R.string.security_warning_install_trigger),
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }

                Spacer(modifier = Modifier.height(12.dp))
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = stringResource(R.string.security_warning_command_header) + ":",
                        style = MaterialTheme.typography.titleSmall,
                        modifier = Modifier.weight(1f),
                    )
                    val context = androidx.compose.ui.platform.LocalContext.current
                    IconButton(
                        onClick = {
                            val clipboard =
                                context.getSystemService(Context.CLIPBOARD_SERVICE)
                                    as ClipboardManager
                            val clip = ClipData.newPlainText("Command", command)
                            clipboard.setPrimaryClip(clip)
                        },
                        modifier = Modifier.size(24.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.ContentCopy,
                            contentDescription =
                                stringResource(R.string.security_warning_copy_desc),
                            modifier = Modifier.size(16.dp),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
                Spacer(modifier = Modifier.height(4.dp))
                Surface(
                    modifier = Modifier.fillMaxWidth().heightIn(max = 150.dp),
                    shape = RoundedCornerShape(8.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant,
                ) {
                    SelectionContainer {
                        Column(
                            modifier = Modifier.padding(12.dp).verticalScroll(rememberScrollState())
                        ) {
                            Text(
                                text = command,
                                style = MaterialTheme.typography.bodyMedium,
                                fontFamily = FontFamily.Monospace,
                            )
                        }
                    }
                }
            }
        },
        confirmButton = {
            Button(
                onClick = onConfirm,
                colors =
                    ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
            ) {
                Text(stringResource(R.string.security_warning_btn_run))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(android.R.string.cancel)) }
        },
    )
}

@Composable
private fun TerminalBlockedDialog(
    command: String,
    sourceApp: String?,
    isDeepLink: Boolean,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.security_blocked_title)) },
        text = {
            Column {
                Text(stringResource(R.string.security_blocked_message, command))

                val (appName, appIcon) = rememberAppInfo(sourceApp, isDeepLink)
                Spacer(modifier = Modifier.height(12.dp))
                Text(
                    stringResource(R.string.security_warning_requesting_app),
                    style = MaterialTheme.typography.titleSmall,
                )
                Spacer(modifier = Modifier.height(4.dp))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    if (appIcon != null) {
                        AndroidView(
                            factory = { ctx ->
                                android.widget.ImageView(ctx).apply { setImageDrawable(appIcon) }
                            },
                            modifier = Modifier.size(24.dp),
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                    }
                    Text(appName, style = MaterialTheme.typography.bodyMedium)
                }
            }
        },
        confirmButton = {
            Button(onClick = onDismiss) { Text(stringResource(android.R.string.ok)) }
        },
    )
}

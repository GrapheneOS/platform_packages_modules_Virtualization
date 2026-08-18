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
import android.net.Uri
import android.os.Bundle
import android.util.Log
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.clickable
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
import androidx.compose.material3.Checkbox
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.lifecycleScope
import com.android.system.virtualmachine.flags.Flags
import com.android.virtualization.terminal.LinuxVmManager
import com.android.virtualization.terminal.R
import com.android.virtualization.terminal.new2.core.CommandValidator
import com.android.virtualization.terminal.new2.core.InstallState
import com.android.virtualization.terminal.new2.core.Installer
import com.android.virtualization.terminal.new2.core.SafUriResolver
import com.android.virtualization.terminal.new2.core.ShareDirectoryIntentHelper
import com.android.virtualization.terminal.new2.core.TerminalSessionRepository
import com.android.virtualization.terminal.new2.core.VmController
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class TerminalIntentActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        when {
            Flags.selectiveHostFileSharing() && intent.action == ACTION_SHARE_DIRECTORY -> {
                handleActionShareDirectory()
            }
            intent.action == Intent.ACTION_VIEW -> handleActionViewCommand()
            else -> {
                finish()
            }
        }
    }

    private fun handleActionShareDirectory() {
        val callingPkg = callingPackage
        if (callingPkg == null) {
            Log.w(
                TAG,
                "Share directory intent rejected: caller must be an activity started for" +
                    " result",
            )
            setResult(RESULT_CANCELED)
            finish()
            return
        }
        val shareUri = extractShareUri(intent)
        if (shareUri == null) {
            setResult(RESULT_CANCELED)
            finish()
            return
        }
        val path = SafUriResolver.resolveUriToPathWithFallback(this, shareUri)
        val rawDisplayPath = SafUriResolver.getDisplayPath(this, path)
        val displayPath = ShareDirectoryIntentHelper.sanitizeDisplayPath(rawDisplayPath)
        setContent {
            MaterialTheme {
                ShareFolderIntentDialog(
                    displayPath = displayPath,
                    sourceApp = callingPkg,
                    onConfirm = { handleShareDirectoryConfirmed(shareUri, displayPath) },
                    onDismiss = {
                        setResult(RESULT_CANCELED)
                        finish()
                    },
                )
            }
        }
    }

    private fun handleActionViewCommand() {
        val intentData = intent.data
        if (intentData == null || intentData.host != LinuxVmManager.HOST_START) {
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        val cmd = intentData.getQueryParameter(LinuxVmManager.PARAM_CMD) ?: ""
        if (cmd.isEmpty()) {
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        val callingPkg = callingPackage
        if (callingPkg == null) {
            Log.w(
                TAG,
                "Command execution intent rejected: caller must be an activity started for" +
                    " result",
            )
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        val isSafe = CommandValidator.isSafe(cmd)
        val isInstalled = Installer.installState.value is InstallState.Installed
        val isBg =
            intentData.getBooleanQueryParameter(LinuxVmManager.PARAM_BACKGROUND, false) ||
                intent.getBooleanExtra(EXTRA_GO_BACKGROUND, false)

        setContent {
            MaterialTheme {
                if (isSafe) {
                    TerminalIntentDialog(
                        command = cmd,
                        sourceApp = callingPkg,
                        isInstalled = isInstalled,
                        initialGoBackground = isBg,
                        onConfirm = { goBackground ->
                            launchMainActivity(cmd, callingPkg, goBackground)
                            setResult(RESULT_OK)
                            finish()
                        },
                        onDismiss = {
                            setResult(RESULT_CANCELED)
                            finish()
                        },
                    )
                } else {
                    TerminalBlockedDialog(
                        command = cmd,
                        sourceApp = callingPkg,
                        onDismiss = {
                            setResult(RESULT_CANCELED)
                            finish()
                        },
                    )
                }
            }
        }
    }

    private fun extractShareUri(intent: Intent): Uri? {
        if (
            !ShareDirectoryIntentHelper.isValidShareDirectoryIntent(
                intent.action,
                intent.data?.scheme,
            )
        ) {
            return null
        }
        return intent.data
    }

    private fun handleShareDirectoryConfirmed(uri: Uri, displayPath: String) {
        val takeFlags: Int =
            Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        try {
            contentResolver.takePersistableUriPermission(uri, takeFlags)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to take persistable URI permission for $uri", e)
            Toast.makeText(
                    this,
                    getString(R.string.failed_to_share_folder_permission),
                    Toast.LENGTH_SHORT,
                )
                .show()
            setResult(RESULT_CANCELED)
            finish()
            return
        }

        lifecycleScope.launch(Dispatchers.IO) {
            val result = VmController.shareDirectory(uri)
            withContext(Dispatchers.Main) {
                if (result.isSuccess) {
                    Toast.makeText(
                            this@TerminalIntentActivity,
                            getString(R.string.share_folder_intent_success_toast, displayPath),
                            Toast.LENGTH_SHORT,
                        )
                        .show()
                    setResult(RESULT_OK)
                } else {
                    Log.w(
                        TAG,
                        "Failed to share directory $uri ($displayPath)",
                        result.exceptionOrNull(),
                    )
                    Toast.makeText(
                            this@TerminalIntentActivity,
                            getString(R.string.failed_to_share_folder_permission_error),
                            Toast.LENGTH_SHORT,
                        )
                        .show()
                    setResult(RESULT_CANCELED)
                }
                finish()
            }
        }
    }

    private fun launchMainActivity(
        cmd: String,
        referrerApp: String?,
        goBackground: Boolean = false,
    ) {
        Log.d(TAG, "launchMainActivity: cmd=$cmd, goBackground=$goBackground")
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
                if (goBackground) {
                    putExtra(EXTRA_GO_BACKGROUND, true)
                }
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            }
        startActivity(nextIntent)
    }

    companion object {
        private const val TAG = "TerminalIntentActivity"
        const val ACTION_SHARE_DIRECTORY = ShareDirectoryIntentHelper.ACTION_SHARE_DIRECTORY
        const val EXTRA_APPROVED_COMMAND =
            "com.android.virtualization.terminal.EXTRA_APPROVED_COMMAND"
        const val EXTRA_COMMAND_TOKEN = "com.android.virtualization.terminal.EXTRA_COMMAND_TOKEN"
        const val EXTRA_GO_BACKGROUND = "com.android.virtualization.terminal.EXTRA_GO_BACKGROUND"
    }
}

@Composable
private fun rememberAppInfo(packageName: String?): Pair<String, Drawable?> {
    val context = LocalContext.current
    if (packageName == null) {
        return stringResource(R.string.security_warning_unknown_app) to null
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
    initialGoBackground: Boolean = false,
    onConfirm: (goBackground: Boolean) -> Unit,
    onDismiss: () -> Unit,
) {
    var goBackground by remember { mutableStateOf(initialGoBackground) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.security_warning_title)) },
        text = {
            Column {
                Text(stringResource(R.string.security_warning_message))

                val (appName, appIcon) = rememberAppInfo(sourceApp)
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

                Spacer(modifier = Modifier.height(12.dp))
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth().clickable { goBackground = !goBackground },
                ) {
                    Checkbox(checked = goBackground, onCheckedChange = { goBackground = it })
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = stringResource(R.string.security_warning_option_background),
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onConfirm(goBackground) },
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
private fun TerminalBlockedDialog(command: String, sourceApp: String?, onDismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.security_blocked_title)) },
        text = {
            Column {
                Text(stringResource(R.string.security_blocked_message, command))

                val (appName, appIcon) = rememberAppInfo(sourceApp)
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

@Composable
private fun ShareFolderIntentDialog(
    displayPath: String,
    sourceApp: String?,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.share_folder_intent_dialog_title)) },
        text = {
            Column {
                Text(stringResource(R.string.share_folder_intent_dialog_message))

                val (appName, appIcon) = rememberAppInfo(sourceApp)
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

                Spacer(modifier = Modifier.height(12.dp))
                Text(
                    stringResource(R.string.share_folder_intent_path_header),
                    style = MaterialTheme.typography.titleSmall,
                )
                Spacer(modifier = Modifier.height(4.dp))
                Surface(
                    shape = RoundedCornerShape(8.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = displayPath,
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.padding(12.dp),
                    )
                }
            }
        },
        confirmButton = {
            Button(onClick = onConfirm) {
                Text(stringResource(R.string.share_folder_intent_btn_allow))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(android.R.string.cancel)) }
        },
    )
}

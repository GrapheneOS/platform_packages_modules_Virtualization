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

package com.android.virtualization.terminal

import android.app.Activity
import android.content.ContentProvider
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.pm.ProviderInfo
import android.net.Uri
import android.os.Bundle
import android.test.mock.MockContentResolver
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.google.common.truth.Truth.assertThat
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class LinuxVmManagerTest {

    private lateinit var baseContext: Context
    private lateinit var mockContentResolver: MockContentResolver
    private lateinit var testContext: TestableContext
    private lateinit var fakeStatusProvider: FakeStatusProvider
    private lateinit var manager: LinuxVmManager

    private fun withTestableActivity(block: (TestableActivity) -> Unit) {
        ActivityScenario.launch(TestableActivity::class.java).use { scenario ->
            scenario.onActivity(block)
        }
    }

    @Before
    fun setUp() {
        baseContext = ApplicationProvider.getApplicationContext()
        mockContentResolver = MockContentResolver()
        fakeStatusProvider = FakeStatusProvider()
        fakeStatusProvider.initialize(baseContext, LinuxVmManager.PROVIDER_AUTHORITY)
        mockContentResolver.addProvider(LinuxVmManager.PROVIDER_AUTHORITY, fakeStatusProvider)

        testContext = TestableContext(baseContext, mockContentResolver)
        manager = LinuxVmManager.getInstance(testContext)
    }

    @Test
    fun testRunCommandThrowsOnBlankCommand() = withTestableActivity { activity ->
        assertThrows(IllegalArgumentException::class.java) { manager.runCommand(activity, "") }
        assertThrows(IllegalArgumentException::class.java) { manager.runCommand(activity, "   ") }
    }

    @Test
    fun testRunCommandThrowsOnEmptyList() = withTestableActivity { activity ->
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(activity, emptyList<String>())
        }
    }

    @Test
    fun testRunCommandThrowsOnNewlinesAndControlChars() = withTestableActivity { activity ->
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(activity, "echo hello\nrm -rf ~")
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(activity, listOf("echo", "hello\nrm -rf ~"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(activity, listOf("echo", "hello\rrm -rf ~"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(activity, listOf("echo", "hello\u0000world"))
        }
    }

    @Test
    fun testShareDirectoryThrowsOnNonContentScheme() = withTestableActivity { activity ->
        assertThrows(IllegalArgumentException::class.java) {
            manager.shareDirectory(activity, Uri.parse("file:///storage/emulated/0/Download"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.shareDirectory(activity, Uri.parse("http://example.com/folder"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.shareDirectory(activity, Uri.parse("android-terminal://start"))
        }
        assertThrows(IllegalArgumentException::class.java) {
            manager.shareDirectory(activity, Uri.parse(""))
        }
    }

    @Test
    fun testShareDirectoryLaunchesActivityForResultWithCorrectIntent() =
        withTestableActivity { activity ->
            val uri =
                Uri.parse(
                    "content://com.android.externalstorage.documents/tree/primary%3ADocuments"
                )
            manager.shareDirectory(activity, uri, requestCode = 100)

            val launchedIntent = activity.lastStartedIntent
            assertThat(launchedIntent).isNotNull()
            assertThat(activity.lastRequestCode).isEqualTo(100)
            assertThat(launchedIntent!!.action).isEqualTo(LinuxVmManager.ACTION_SHARE_DIRECTORY)
            assertThat(launchedIntent.`package`).isEqualTo(LinuxVmManager.PACKAGE_NAME)
            assertThat(launchedIntent.data).isEqualTo(uri)
            assertThat(launchedIntent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
                .isEqualTo(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            assertThat(launchedIntent.flags and Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                .isEqualTo(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            assertThat(launchedIntent.flags and Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
                .isEqualTo(Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }

    @Test
    fun testRunCommandLaunchesActivityForResultWithCorrectIntent() =
        withTestableActivity { activity ->
            manager.runCommand(activity, "uname -a", requestCode = 42)

            val launchedIntent = activity.lastStartedIntent
            assertThat(launchedIntent).isNotNull()
            assertThat(activity.lastRequestCode).isEqualTo(42)
            assertThat(launchedIntent!!.action).isEqualTo(Intent.ACTION_VIEW)
            assertThat(launchedIntent.`package`).isEqualTo(LinuxVmManager.PACKAGE_NAME)

            val uri = launchedIntent.data
            assertThat(uri).isNotNull()
            assertThat(uri!!.scheme).isEqualTo(LinuxVmManager.SCHEME)
            assertThat(uri.host).isEqualTo(LinuxVmManager.HOST_START)
            assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_CMD)).isEqualTo("uname -a")
            assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_BACKGROUND)).isEqualTo("false")
        }

    @Test
    fun testRunCommandWithBackgroundOption() = withTestableActivity { activity ->
        manager.runCommand(activity, "uname -a", background = true, requestCode = 42)

        val launchedIntent = activity.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        assertThat(activity.lastRequestCode).isEqualTo(42)
        assertThat(launchedIntent!!.action).isEqualTo(Intent.ACTION_VIEW)
        assertThat(launchedIntent.`package`).isEqualTo(LinuxVmManager.PACKAGE_NAME)

        val uri = launchedIntent.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.scheme).isEqualTo(LinuxVmManager.SCHEME)
        assertThat(uri.host).isEqualTo(LinuxVmManager.HOST_START)
        assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_CMD)).isEqualTo("uname -a")
        assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_BACKGROUND)).isEqualTo("true")
    }

    @Test
    fun testCopyAndRun_launchesActivityForResultWithCorrectIntent() =
        withTestableActivity { activity ->
            val sourceUri = Uri.parse("content://com.example.provider/file.py")
            val destPath = "scripts/file.py"
            val command = listOf("python3", "scripts/file.py", "--verbose")

            manager.runCommand(activity, sourceUri, destPath, command, requestCode = 42)

            val launchedIntent = activity.lastStartedIntent
            assertThat(launchedIntent).isNotNull()
            assertThat(activity.lastRequestCode).isEqualTo(42)
            assertThat(launchedIntent!!.action).isEqualTo(Intent.ACTION_VIEW)
            assertThat(launchedIntent.`package`).isEqualTo(LinuxVmManager.PACKAGE_NAME)

            val uri = launchedIntent.data
            assertThat(uri).isNotNull()
            assertThat(uri!!.scheme).isEqualTo(LinuxVmManager.SCHEME)
            assertThat(uri.host).isEqualTo(LinuxVmManager.HOST_START)
            assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_CMD))
                .isEqualTo("'python3' 'scripts/file.py' '--verbose'")
            assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_DEST_PATH))
                .isEqualTo("scripts/file.py")

            val clipData = launchedIntent.clipData
            assertThat(clipData).isNotNull()
            assertThat(clipData!!.itemCount).isEqualTo(1)
            assertThat(clipData.getItemAt(0).uri).isEqualTo(sourceUri)

            assertThat(launchedIntent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION)
                .isEqualTo(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }

    @Test
    fun testCopyAndRun_withBackgroundOption() = withTestableActivity { activity ->
        val sourceUri = Uri.parse("content://com.example.provider/file.py")
        val destPath = "scripts/file.py"
        val command = listOf("python3", "scripts/file.py")

        manager.runCommand(
            activity,
            sourceUri,
            destPath,
            command,
            background = true,
            requestCode = 42,
        )

        val launchedIntent = activity.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        val uri = launchedIntent!!.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.getQueryParameter(LinuxVmManager.PARAM_BACKGROUND)).isEqualTo("true")
    }

    @Test
    fun testRunCommand_withSourceUri_throwsOnNewlinesAndControlChars() =
        withTestableActivity { activity ->
            val uri = Uri.parse("content://com.example.provider/file.py")
            val destPath = "scripts/file.py"

            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, destPath, listOf("python3", "file.py\nrm -rf ~"))
            }
            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, destPath, listOf("python3", "file.py\rrm -rf ~"))
            }
            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, destPath, listOf("python3", "file.py\u0000world"))
            }
        }

    @Test
    fun testRunCommandWithListEscapesArguments() = withTestableActivity { activity ->
        manager.runCommand(activity, listOf("echo", "hello world", "it's a test"))

        val launchedIntent = activity.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        val uri = launchedIntent!!.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.getQueryParameter(LinuxVmManager.PARAM_CMD))
            .isEqualTo("'echo' 'hello world' 'it'\\''s a test'")
    }

    @Test
    fun testGetStatus_returnsCorrectStatus() {
        fakeStatusProvider.isInstalled = true
        fakeStatusProvider.isRunning = true
        fakeStatusProvider.isInstalling = false
        fakeStatusProvider.isForeground = false

        val status = manager.getStatus()
        assertThat(status).isNotNull()
        assertThat(status?.isInstalled).isTrue()
        assertThat(status?.isRunning).isTrue()
        assertThat(status?.isInstalling).isFalse()
        assertThat(status?.isForeground).isFalse()

        fakeStatusProvider.isRunning = false
        fakeStatusProvider.isInstalling = true
        fakeStatusProvider.isForeground = true
        val status2 = manager.getStatus()
        assertThat(status2?.isRunning).isFalse()
        assertThat(status2?.isInstalling).isTrue()
        assertThat(status2?.isForeground).isTrue()
    }

    @Test
    fun testRegisterStatusListener_receivesUpdates() {
        fakeStatusProvider.isInstalled = true
        fakeStatusProvider.isRunning = false
        fakeStatusProvider.isInstalling = false
        fakeStatusProvider.isForeground = false

        val statuses = mutableListOf<LinuxVmStatus>()
        val subscription = manager.registerStatusListener { statuses.add(it) }

        // Initial callback on registration
        assertThat(statuses).hasSize(1)
        assertThat(statuses[0].isInstalled).isTrue()
        assertThat(statuses[0].isRunning).isFalse()
        assertThat(statuses[0].isInstalling).isFalse()
        assertThat(statuses[0].isForeground).isFalse()

        // Simulate VM start & foreground transition & content observer trigger
        fakeStatusProvider.isRunning = true
        fakeStatusProvider.isForeground = true
        testContext.contentResolver.notifyChange(LinuxVmManager.STATUS_URI, null)

        assertThat(statuses).hasSize(2)
        assertThat(statuses[1].isRunning).isTrue()
        assertThat(statuses[1].isForeground).isTrue()

        // Subscription close
        subscription.close()
    }

    @Test
    fun testRunCommandWithVarargsEscapesArguments() = withTestableActivity { activity ->
        manager.runCommand(activity, "echo", "hello world", "it's a test")

        val launchedIntent = activity.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        val uri = launchedIntent!!.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.getQueryParameter(LinuxVmManager.PARAM_CMD))
            .isEqualTo("'echo' 'hello world' 'it'\\''s a test'")
    }

    @Test
    fun testIsAutoPortForwardEnabled() {
        fakeStatusProvider.isAutoPortForwardEnabled = true
        assertThat(manager.isAutoPortForwardEnabled()).isTrue()

        fakeStatusProvider.isAutoPortForwardEnabled = false
        assertThat(manager.isAutoPortForwardEnabled()).isFalse()
    }

    @Test
    fun testSetAutoPortForwardEnabled() {
        fakeStatusProvider.isAutoPortForwardEnabled = false

        val result = manager.setAutoPortForwardEnabled(true)
        assertThat(result).isTrue()
        assertThat(fakeStatusProvider.isAutoPortForwardEnabled).isTrue()

        val result2 = manager.setAutoPortForwardEnabled(false)
        assertThat(result2).isTrue()
        assertThat(fakeStatusProvider.isAutoPortForwardEnabled).isFalse()
    }

    @Test
    fun testRunCommand_withSourceUri_emptyCommand_throwsException() =
        withTestableActivity { activity ->
            val uri = Uri.parse("content://com.android.test.fileprovider/test.sh")

            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, "test.sh", emptyList())
            }
        }

    @Test
    fun testRunCommand_withSourceUri_invalidDestPath_throwsException() =
        withTestableActivity { activity ->
            val uri = Uri.parse("content://com.android.test.fileprovider/test.py")

            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, "", listOf("python3", "test.py"))
            }
            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(
                    activity,
                    uri,
                    "/home/droid/test.py",
                    listOf("python3", "test.py"),
                )
            }
            assertThrows(IllegalArgumentException::class.java) {
                manager.runCommand(activity, uri, "scripts/", listOf("python3", "test.py"))
            }
        }

    class TestableActivity : Activity() {
        var lastStartedIntent: Intent? = null
        var lastRequestCode: Int = -1

        override fun startActivityForResult(intent: Intent, requestCode: Int) {
            lastStartedIntent = intent
            lastRequestCode = requestCode
        }
    }

    class TestableContext(base: Context, private val mockCr: MockContentResolver) :
        ContextWrapper(base) {
        override fun getApplicationContext(): Context = this

        override fun getContentResolver(): android.content.ContentResolver = mockCr
    }

    class FakeStatusProvider : ContentProvider() {
        var isInstalled: Boolean = false
        var isRunning: Boolean = false
        var isInstalling: Boolean = false
        var isForeground: Boolean = false
        var isAutoPortForwardEnabled: Boolean = false

        fun initialize(context: Context, authority: String) {
            val info = ProviderInfo().apply { this.authority = authority }
            attachInfo(context, info)
        }

        override fun onCreate(): Boolean = true

        override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
            return when (method) {
                LinuxVmManager.METHOD_GET_VM_STATUS -> {
                    Bundle().apply {
                        putBoolean(LinuxVmManager.KEY_IS_INSTALLED, isInstalled)
                        putBoolean(LinuxVmManager.KEY_IS_RUNNING, isRunning)
                        putBoolean(LinuxVmManager.KEY_IS_INSTALLING, isInstalling)
                        putBoolean(LinuxVmManager.KEY_IS_FOREGROUND, isForeground)
                    }
                }
                LinuxVmManager.METHOD_IS_AUTO_PORT_FORWARD_ENABLED -> {
                    Bundle().apply {
                        putBoolean(
                            LinuxVmManager.KEY_IS_AUTO_PORT_FORWARD_ENABLED,
                            isAutoPortForwardEnabled,
                        )
                    }
                }
                LinuxVmManager.METHOD_SET_AUTO_PORT_FORWARD_ENABLED -> {
                    isAutoPortForwardEnabled =
                        extras?.getBoolean(LinuxVmManager.KEY_IS_AUTO_PORT_FORWARD_ENABLED, false)
                            ?: false
                    Bundle().apply { putBoolean(LinuxVmManager.KEY_RESULT, true) }
                }
                else -> null
            }
        }

        override fun query(
            uri: Uri,
            projection: Array<out String>?,
            selection: String?,
            selectionArgs: Array<out String>?,
            sortOrder: String?,
        ): android.database.Cursor? = null

        override fun getType(uri: Uri): String? = null

        override fun insert(uri: Uri, values: android.content.ContentValues?): Uri? = null

        override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int =
            0

        override fun update(
            uri: Uri,
            values: android.content.ContentValues?,
            selection: String?,
            selectionArgs: Array<out String>?,
        ): Int = 0
    }
}

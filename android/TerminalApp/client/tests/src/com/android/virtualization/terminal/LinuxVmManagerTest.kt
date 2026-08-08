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

package com.android.virtualization.terminal.tests

import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.android.virtualization.terminal.LinuxVmManager
import com.google.common.truth.Truth.assertThat
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class LinuxVmManagerTest {

    private lateinit var baseContext: Context
    private lateinit var testContext: TestableContext
    private lateinit var manager: LinuxVmManager

    @Before
    fun setUp() {
        baseContext = ApplicationProvider.getApplicationContext()
        testContext = TestableContext(baseContext)
        manager = LinuxVmManager.getInstance(testContext)
    }

    @Test
    fun testRunCommandThrowsOnBlankCommand() {
        assertThrows(IllegalArgumentException::class.java) { manager.runCommand("") }

        assertThrows(IllegalArgumentException::class.java) { manager.runCommand("   ") }
    }

    @Test
    fun testRunCommandThrowsOnEmptyList() {
        assertThrows(IllegalArgumentException::class.java) {
            manager.runCommand(emptyList<String>())
        }
    }

    @Test
    fun testRunCommandLaunchesActivityWithCorrectIntent() {
        manager.runCommand("uname -a")

        val launchedIntent = testContext.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        assertThat(launchedIntent!!.action).isEqualTo(Intent.ACTION_VIEW)
        assertThat(launchedIntent.`package`).isEqualTo(LinuxVmManager.PACKAGE_NAME)
        assertThat(launchedIntent.flags and Intent.FLAG_ACTIVITY_NEW_TASK)
            .isEqualTo(Intent.FLAG_ACTIVITY_NEW_TASK)

        val uri = launchedIntent.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.scheme).isEqualTo(LinuxVmManager.SCHEME)
        assertThat(uri.host).isEqualTo(LinuxVmManager.HOST_START)
        assertThat(uri.getQueryParameter(LinuxVmManager.PARAM_CMD)).isEqualTo("uname -a")
    }

    @Test
    fun testRunCommandWithListEscapesArguments() {
        manager.runCommand(listOf("echo", "hello world", "it's a test"))

        val launchedIntent = testContext.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        val uri = launchedIntent!!.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.getQueryParameter(LinuxVmManager.PARAM_CMD))
            .isEqualTo("'echo' 'hello world' 'it'\\''s a test'")
    }

    @Test
    fun testRunCommandWithVarargsEscapesArguments() {
        manager.runCommand("echo", "hello world", "it's a test")

        val launchedIntent = testContext.lastStartedIntent
        assertThat(launchedIntent).isNotNull()
        val uri = launchedIntent!!.data
        assertThat(uri).isNotNull()
        assertThat(uri!!.getQueryParameter(LinuxVmManager.PARAM_CMD))
            .isEqualTo("'echo' 'hello world' 'it'\\''s a test'")
    }

    class TestableContext(base: Context) : ContextWrapper(base) {
        var lastStartedIntent: Intent? = null

        override fun getApplicationContext(): Context = this

        override fun startActivity(intent: Intent) {
            lastStartedIntent = intent
        }
    }
}

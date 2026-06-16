/*
 * Copyright 2025 The Android Open Source Project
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

import android.app.ActivityOptions
import android.app.Application as AndroidApplication
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.KeyEvent
import android.view.MotionEvent
import android.widget.Toast
import com.android.virtualization.terminal.new2.core.Installer
import com.android.virtualization.terminal.new2.core.VmController
import java.io.File
import java.util.concurrent.ConcurrentSkipListMap
import java.util.concurrent.atomic.AtomicLong

data class WaylandWindow(
    val activityId: Long,
    val activity: WaylandActivity,
    val surfaceState: Boolean,
)

public class Application : AndroidApplication() {
    private var initThread: Thread? = null

    override fun onCreate() {
        super.onCreate()
        initialize()
        Installer.initialize(this)
        VmController.initialize(this)
        setupNotificationChannels()

        initWaylandBridge()
    }

    override fun onTerminate() {
        super.onTerminate()
        initThread?.interrupt()
        try {
            initThread?.join(1000)
        } catch (e: InterruptedException) {
            Log.w("VmTerminalApp", "Interrupted during JNI thread join", e)
        }
        initThread = null
    }

    private fun initialize() {
        betterBugEnabled = BetterBugLauncher.isBetterBugEnabled(this)
    }

    private fun setupNotificationChannels() {
        val nm = getSystemService<NotificationManager>(NotificationManager::class.java)

        nm.createNotificationChannel(
            NotificationChannel(
                CHANNEL_LONG_RUNNING_ID,
                getString(R.string.notif_channel_long_running),
                NotificationManager.IMPORTANCE_DEFAULT,
            )
        )

        nm.createNotificationChannel(
            NotificationChannel(
                CHANNEL_SYSTEM_EVENTS_ID,
                getString(R.string.notif_channel_system_events),
                NotificationManager.IMPORTANCE_HIGH,
            )
        )
    }

    private fun initWaylandBridge() {
        try {
            System.loadLibrary("wayland_android_bridge")
            waylandBridgeAvailable = true
        } catch (e: UnsatisfiedLinkError) {
            Log.w("VmTerminalApp", "Failed to load wayland_android_bridge", e)
            waylandBridgeAvailable = false
            return
        }

        appObject = this
        // Use a larger stack size (4MB) to prevent StackOverflowError during Vulkan/Wayland
        // rendering operations in the JNI bridge.
        initThread =
            Thread(
                null,
                {
                    if (waylandBridgeAvailable) {
                        nativeEntry()
                    }
                },
                "WaylandBridgeInit",
                4 * 1024 * 1024L,
            )
        initThread?.start()
    }

    private external fun nativeEntry()

    private external fun waylandSurfaceEventNoArg(activityId: Long, eventType: Int)

    private external fun waylandSurfaceCreated(activityId: Long, surface: android.view.Surface)

    private external fun waylandSurfaceChanged(
        activityId: Long,
        format: Int,
        width: Int,
        height: Int,
    )

    external fun keyEventHandler(activityId: Long, keyEvent: KeyEvent)

    external fun motionEventHandler(activityId: Long, motionEvent: MotionEvent)

    fun registerWaylandActivity(activityId: Long, activity: WaylandActivity) {
        allWaylandWindows[activityId] = WaylandWindow(activityId, activity, false)
    }

    fun onWaylandSurfaceCreated(activityId: Long, surface: android.view.Surface) {
        val window = allWaylandWindows[activityId]
        if (window != null) {
            allWaylandWindows[activityId] = WaylandWindow(activityId, window.activity, true)
            if (waylandBridgeAvailable) {
                waylandSurfaceCreated(activityId, surface)
            } else {
                Log.w(
                    "VmTerminalApp",
                    "waylandBridgeNotAvailable when surface created for activityId $activityId",
                )
            }
        } else {
            Log.w("VmTerminalApp", "onWaylandSurfaceCreated: activityId $activityId not registered")
        }
    }

    fun onWaylandSurfaceChanged(activityId: Long, format: Int, width: Int, height: Int) {
        if (waylandBridgeAvailable) {
            waylandSurfaceChanged(activityId, format, width, height)
        }
    }

    fun onWaylandSurfaceDestroyed(activityId: Long) {
        if (waylandBridgeAvailable) {
            waylandSurfaceEventNoArg(activityId, 1)
        }
    }

    fun onWaylandSurfaceRedrawNeeded(activityId: Long) {
        if (waylandBridgeAvailable) {
            waylandSurfaceEventNoArg(activityId, 2)
        }
    }

    companion object {
        const val CHANNEL_LONG_RUNNING_ID = "long_running"
        const val CHANNEL_SYSTEM_EVENTS_ID = "system_events"

        // Primitives can't be lazyinit. Provide default.
        var betterBugEnabled: Boolean = false
            private set

        const val EXTRA_WAYLAND_ACTIVITY_ID = "dev.crosvm.waylandbridge.ACTIVITY_ID"

        lateinit var appObject: Application
        private val nextSurfaceRequestId = AtomicLong(0)
        var allWaylandWindows: ConcurrentSkipListMap<Long, WaylandWindow> = ConcurrentSkipListMap()
        var waylandBridgeAvailable = false
            private set

        @JvmStatic
        fun createWaylandActivity(widthInPixels: Int, heightInPixels: Int): Long {
            val intent = Intent(appObject, WaylandActivity::class.java)
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            intent.addFlags(Intent.FLAG_ACTIVITY_MULTIPLE_TASK)

            val activityId = nextSurfaceRequestId.getAndAdd(1)
            intent.putExtra(EXTRA_WAYLAND_ACTIVITY_ID, activityId)

            val bounds = Rect(0, 0, widthInPixels, heightInPixels)
            val activityOptions = ActivityOptions.makeBasic()
            activityOptions.launchBounds = bounds

            appObject.startActivity(intent, activityOptions.toBundle())
            return activityId
        }

        @JvmStatic
        @Synchronized
        fun closeWaylandActivity(id: Long) {
            // TODO(b/330257000): Remove this after upstream clean up as it is not used.
            val window = allWaylandWindows[id]
            window?.activity?.shutdown()
            allWaylandWindows.remove(id)
        }

        @JvmStatic
        fun unregisterWaylandActivity(id: Long) {
            allWaylandWindows.remove(id)
        }

        @JvmStatic private external fun openSocketFileOPath(path: String): Int

        @JvmStatic
        fun getWaylandSocketFileOPathFd(context: Context): ParcelFileDescriptor? {
            if (!waylandBridgeAvailable) {
                return null
            }
            val socketFile = File(context.filesDir, "wayland-0")
            if (!socketFile.exists()) {
                Log.e("VmTerminalApp", "Wayland socket file not found: ${socketFile.absolutePath}")
                return null
            }
            Log.i(
                "VmTerminalApp",
                "Opening Wayland socket file with O_PATH: ${socketFile.absolutePath}",
            )

            val fd = openSocketFileOPath(socketFile.absolutePath)
            if (fd < 0) {
                Log.e(
                    "VmTerminalApp",
                    "Failed to open socket file with O_PATH: ${socketFile.absolutePath}",
                )
                return null
            }
            return ParcelFileDescriptor.adoptFd(fd)
        }

        @JvmStatic
        fun sendToast(toast_text: String) {
            val mainThreadHandler = Handler(Looper.getMainLooper())
            mainThreadHandler.post {
                Toast.makeText(appObject, toast_text, Toast.LENGTH_SHORT).show()
            }
        }

        fun getInstance(c: Context): Application = c.getApplicationContext() as Application
    }
}

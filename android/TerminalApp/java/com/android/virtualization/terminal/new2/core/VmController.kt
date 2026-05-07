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
package com.android.virtualization.terminal.new2.core

import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.IBinder
import android.os.StatFs
import android.os.SystemProperties
import android.system.virtualizationcommon.IGuestAgent
import android.system.virtualizationservice.DisplayConfig
import android.system.virtualmachine.VirtualMachine
import android.system.virtualmachine.VirtualMachineCallback
import android.system.virtualmachine.VirtualMachineCustomImageConfig
import android.system.virtualmachine.VirtualMachineException
import android.system.virtualmachine.VirtualMachineManager
import android.util.Log
import com.android.system.virtualmachine.flags.Flags
import com.android.virtualization.debian.aidl.IDebianService
import com.android.virtualization.terminal.AndroidToVmBridge
import com.android.virtualization.terminal.CertificateUtils
import com.android.virtualization.terminal.ConfigJson
import com.android.virtualization.terminal.GraphicsManager
import com.android.virtualization.terminal.InstalledImage
import com.android.virtualization.terminal.InstalledImage.Companion.roundUp
import com.android.virtualization.terminal.Logger
import com.android.virtualization.terminal.new2.ui.main.SettingsViewModel
import com.android.virtualization.terminal.new2.util.LoggingMutableStateFlow
import java.io.IOException
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.flatMapLatest
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

object VmController {
    private val TAG = "VmController"

    private lateinit var context: Context
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private val repositoryScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _vmState = LoggingMutableStateFlow<VmState>(MutableStateFlow(VmState.Ready), TAG)
    val vmState: StateFlow<VmState> = _vmState.asStateFlow()

    class OomException : RuntimeException("VM died due to OOM")

    private val _sessionDiscarded = MutableSharedFlow<String>()
    val sessionDiscarded: SharedFlow<String> = _sessionDiscarded.asSharedFlow()

    private val _guestAgentController = MutableStateFlow<GuestAgentController?>(null)

    @OptIn(ExperimentalCoroutinesApi::class)
    val ports: StateFlow<List<OpenPort>> =
        _guestAgentController
            .flatMapLatest { controller ->
                // If controller is null, emit a flow containing null
                controller?.ports ?: flowOf(emptyList())
            }
            .stateIn(
                scope = repositoryScope,
                started = SharingStarted.WhileSubscribed(5000),
                initialValue = emptyList(),
            )

    var virtualMachine: VirtualMachine? = null
        private set

    fun initialize(context: Context) {
        this.context = context.applicationContext
        val key = CertificateUtils.createOrGetKey()
        CertificateUtils.writeCertificateToFile(this.context, key.certificate)
    }

    @Synchronized
    fun registerNetworkCallback() {
        if (networkCallback != null) return
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        networkCallback =
            object : ConnectivityManager.NetworkCallback() {
                override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) {
                    val dnsServers =
                        lp.dnsServers.filterIsInstance<java.net.Inet4Address>().map {
                            it.hostAddress
                        }
                    if (dnsServers.isNotEmpty()) {
                        updateGuestDns(dnsServers)
                    } else {
                        Log.w(
                            TAG,
                            "No IPv4 DNS available, skipping sync to preserve guest networking",
                        )
                    }
                }
            }
        cm.registerDefaultNetworkCallback(networkCallback!!)
    }

    @Synchronized
    fun unregisterNetworkCallback() {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        networkCallback?.let {
            cm.unregisterNetworkCallback(it)
            networkCallback = null
        }
    }

    fun updateGuestDns(dnsServers: List<String>) {
        _guestAgentController.value?.let { controller ->
            Log.i(TAG, "Syncing DNS to guest: $dnsServers")
            controller.updateDns(dnsServers)
        }
    }

    fun reset() {
        if (
            _vmState.value == VmState.Stopped ||
                _vmState.value is VmState.Error ||
                _vmState.value == VmState.Rebooting
        ) {
            _vmState.value = VmState.Ready
        }
    }

    fun enablePortForwarding(port: Int, enable: Boolean) {
        _guestAgentController.value?.enablePortForwarding(port, enable)
    }

    val graphicsAccelerationType: GraphicsManager.AccelerationType
        get() = GraphicsManager.getInstance(context).accelerationType

    val isGraphicsAccelerationSupported: Boolean
        get() = GraphicsManager.getInstance(context).isGfxstreamSupported

    fun setGraphicsAccelerationType(type: GraphicsManager.AccelerationType) {
        GraphicsManager.getInstance(context).accelerationType = type
    }

    fun shutdownVm() {
        _guestAgentController.value?.shutdownVm()
    }

    fun pullClipboardFromGuest() {
        _guestAgentController.value?.pullClipboardFromGuest()
    }

    fun pushClipboardToGuest() {
        _guestAgentController.value?.pushClipboardToGuest()
    }

    fun requestSessionDiscard(sessionId: String) {
        repositoryScope.launch { _sessionDiscarded.emit(sessionId) }
    }

    // It should add and then remove a display to reflect the change.
    fun resizeDisplay(width: Int, height: Int, dpi: Int, refreshRate: Int) {
        val vm = virtualMachine ?: return
        try {
            val displays = vm.getDisplays()
            if (displays.isNotEmpty()) {
                val oldDisplay = displays[0]
                if (
                    oldDisplay.config.width == width &&
                        oldDisplay.config.height == height &&
                        oldDisplay.config.refreshRate == refreshRate
                ) {
                    return
                }
            }
            val config = DisplayConfig()
            config.width = width
            config.height = height
            config.horizontalDpi = dpi
            config.verticalDpi = dpi
            config.refreshRate = refreshRate
            vm.addDisplay(config)
            if (displays.isNotEmpty()) {
                val oldDisplay = displays[0]
                vm.removeDisplay(oldDisplay.id)
            }
        } catch (e: Exception) {
            Log.e(TAG, "Failed to resize display", e)
        }
    }

    fun start() {
        if (_vmState.value is VmState.Running || _vmState.value is VmState.Starting) return

        val intent = Intent(context, VmService::class.java)
        context.startForegroundService(intent)
        repositoryScope.launch {
            _vmState.value = VmState.Starting
            registerNetworkCallback()
            try {
                val image = InstalledImage.getDefault(context)
                val json = ConfigJson.from(context, image.configPath)
                val configBuilder = json.toConfigBuilder(context)
                _guestAgentController.value =
                    GuestAgentController(context, image.isAidlGuestAgent(), repositoryScope)

                val sharedPref =
                    context.getSharedPreferences(SettingsViewModel.PREFS_NAME, Context.MODE_PRIVATE)
                val memoryMib =
                    sharedPref.getInt(
                        SettingsViewModel.KEY_MEMORY_MIB,
                        SettingsViewModel.DEFAULT_MEMORY_MIB,
                    )
                configBuilder.setMemoryBytes(memoryMib.toLong() * 1024 * 1024)

                val customImageConfigBuilder = json.toCustomImageConfigBuilder(context)

                // Convert rootfs disk into a sparse file for storage ballooning.
                truncateDiskIfNecessary(image)

                if (image.hasBackup()) {
                    customImageConfigBuilder.addDisk(
                        VirtualMachineCustomImageConfig.Disk.RWDisk(image.backupFile.toString())
                    )
                }

                // Override config for Display
                setDisplayConfig(customImageConfigBuilder)
                setGpuConfig(context, customImageConfigBuilder)
                customImageConfigBuilder.setAudioConfig(
                    VirtualMachineCustomImageConfig.AudioConfig.Builder()
                        .setUseSpeaker(true)
                        .setUseMicrophone(true)
                        .build()
                )
                configBuilder.setCustomImageConfig(customImageConfigBuilder.build())

                val config = configBuilder.build()

                val vmm = context.getSystemService(VirtualMachineManager::class.java)!!
                val vmName = config.customImageConfig!!.name!!

                // We must unconditionally delete the VM directory before calling create().
                // vmm.get() can fail (throwing VirtualMachineException) if the VM directory
                // exists but its contents are corrupted or incomplete (e.g., missing instance_id
                // due to an interrupted creation in a previous run). If we only rely on get()
                // to trigger deletion, these orphaned directories will be left behind, causing
                // vmm.create() to fail with a "VirtualMachineException: virtual machine already
                // exists".
                // Thus, we stop it if running, ignore any get() errors, and always call delete().
                try {
                    vmm.get(vmName)?.let {
                        if (it.status != VirtualMachine.STATUS_STOPPED) {
                            Log.e(TAG, "stopping vm because it is not stopped")
                            it.stop()
                        }
                    }
                } catch (e: VirtualMachineException) {
                    /* ignore */
                }
                try {
                    vmm.delete(vmName)
                } catch (e: VirtualMachineException) {
                    /* ignore */
                }

                val vm = vmm.create(vmName, config)
                virtualMachine = vm
                Logger.setup(context, vm, Executors.newFixedThreadPool(2))

                val callback = VmCallback(context, vmName, _vmState, _guestAgentController)

                vm.setCallback(Executors.newSingleThreadExecutor(), callback)
                vm.run()

                if (canUseTtydOverVsock()) {
                    Log.i(TAG, "Connect to ttyd using vsock")
                    val bridge = AndroidToVmBridge(virtualMachine!!.cid)
                    val port = bridge.start()
                    if (port == null) {
                        Log.e(TAG, "Failed to start bridge")
                        _vmState.value = VmState.Error("Failed to start bridge")
                    } else {
                        Log.d(TAG, "localhost is running with port=" + port)
                        _vmState.value =
                            VmState.Running(TerminalAddress("localhost", port, bridge.secretKey))
                    }
                }

                val timeout = json.getBootTimeoutSecs() ?: 60
                val effectiveTimeout = if (IS_EMULATOR) (timeout * 10) else timeout

                if (image.isAidlGuestAgent()) {
                    repositoryScope.launch {
                        delay(TimeUnit.SECONDS.toMillis(effectiveTimeout.toLong()))
                        if (_vmState.value == VmState.Starting) {
                            _vmState.value = VmState.Error("Timed out waiting for terminal service")
                        }
                    }
                } else if (!canUseTtydOverVsock()) {
                    startTtydDiscovery(effectiveTimeout.toLong())
                }
            } catch (e: Exception) {
                Log.e(TAG, "Failed to start VM", e)
                _vmState.value = VmState.Error(e)
                _guestAgentController.value?.stop()
            }
        }
    }

    private fun setGpuConfig(context: Context, builder: VirtualMachineCustomImageConfig.Builder) {
        if (GraphicsManager.getInstance(context).isGfxstreamEnabled()) {
            builder.addParam("gfxstream_enabled")
            builder.setGpuConfig(
                VirtualMachineCustomImageConfig.GpuConfig.Builder()
                    .setBackend("gfxstream")
                    .setRendererUseEgl(false)
                    .setRendererUseGles(false)
                    .setRendererUseGlx(false)
                    .setRendererUseSurfaceless(true)
                    .setRendererUseVulkan(true)
                    .setContextTypes(arrayOf<String>("gfxstream-vulkan", "gfxstream-composer"))
                    // TODO(b/492372616): check if we need to set these features for kernel 6.12
                    .setRendererFeatures(
                        "VulkanDisableCoherentMemoryAndEmulate:enabled;VulkanAllocateHostVisibleAsUdmabuf:enabled;ExternalBlob:enabled"
                    )
                    .build()
            )
        }
    }

    private fun setDisplayConfig(builder: VirtualMachineCustomImageConfig.Builder) {
        // Set a placeholder display config to prevent gfxstream from crashing when it's enabled.
        // It will be replaced with the actual resolution once the surface is created.
        builder
            .setDisplayConfig(
                VirtualMachineCustomImageConfig.DisplayConfig.Builder()
                    .setWidth(1280)
                    .setHeight(720)
                    .setHorizontalDpi(160)
                    .setVerticalDpi(160)
                    .setRefreshRate(60)
                    .build()
            )
            .useKeyboard(true)
            .useMouse(true)
            .useTouch(true)
            .useTrackpad(true)
    }

    private fun startTtydDiscovery(timeoutSecs: Long) {
        check(!canUseTtydOverVsock()) {
            "startTtydDiscovery should only be called when ttyd over http is used"
        }
        val executor = Executors.newSingleThreadExecutor()
        val nsdManager = context.getSystemService<NsdManager>(NsdManager::class.java)!!
        val queryInfo = NsdServiceInfo()
        queryInfo.serviceType = "_http._tcp"
        queryInfo.serviceName = "ttyd"

        var isDiscovered = false

        val callback =
            object : NsdManager.ServiceInfoCallback {
                override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {}

                override fun onServiceInfoCallbackUnregistered() {
                    executor.shutdown()
                }

                override fun onServiceLost() {}

                override fun onServiceUpdated(info: NsdServiceInfo) {
                    val hasUsableAddress = info.hostAddresses.any { !it.isLinkLocalAddress }

                    if (!hasUsableAddress) {
                        return
                    }

                    if (!isDiscovered) {
                        isDiscovered = true
                        try {
                            nsdManager.unregisterServiceInfoCallback(this)
                        } catch (e: IllegalArgumentException) {
                            // Ignore if already unregistered
                        }
                        val ipAddress =
                            info.hostAddresses
                                .firstOrNull { !it.isLinkLocalAddress }!!
                                .hostAddress!!
                        val port = info.port

                        _vmState.value = VmState.Running(TerminalAddress(ipAddress, port))
                    }
                }
            }

        nsdManager.registerServiceInfoCallback(queryInfo, executor, callback)

        repositoryScope.launch {
            delay(TimeUnit.SECONDS.toMillis(timeoutSecs))
            if (!isDiscovered) {
                try {
                    nsdManager.unregisterServiceInfoCallback(callback)
                } catch (e: IllegalArgumentException) {
                    // Ignore if already unregistered
                }
                _vmState.value = VmState.Error("Timed out waiting for terminal service")
            }
        }
    }

    private fun canUseTtydOverVsock(): Boolean {
        val buildId = InstalledImage.getDefault(context).buildInfo?.buildId ?: 0
        val FIRST_VERSION_SUPPORTS_TTYD_VSOCK = 5106
        return Flags.terminalVmCommunicationRefactoring() &&
            buildId >= FIRST_VERSION_SUPPORTS_TTYD_VSOCK
    }

    fun stop() {
        if (_vmState.value == VmState.Stopped || _vmState.value == VmState.Stopping) return

        repositoryScope.launch {
            _vmState.value = VmState.Stopping
            unregisterNetworkCallback()
            try {
                virtualMachine?.stop()
            } catch (e: VirtualMachineException) {
                Log.w(TAG, "Failed to stop VM", e)
            }
            _vmState.value = VmState.Stopped
        }
    }

    private fun calculateSparseDiskSize(): Long {
        // Create a sparse file with 95% of the total size for storage ballooning.
        val statFs = StatFs(context.filesDir.absolutePath)
        val hostSize = statFs.totalBytes
        return roundUp(hostSize * GUEST_SPARSE_DISK_SIZE_PERCENTAGE / 100)
    }

    private fun truncateDiskIfNecessary(image: InstalledImage) {
        val curSize = image.getApparentSize()
        val physicalSize = image.getPhysicalSize()

        val expectedSize = calculateSparseDiskSize()
        Log.d(
            TAG,
            "rootfs apparent size=$curSize, physical size=$physicalSize, expectedSize=$expectedSize",
        )

        if (curSize != expectedSize) {
            try {
                image.truncate(expectedSize)
            } catch (e: IOException) {
                throw RuntimeException("Failed to truncate a disk", e)
            }
        }
    }

    private const val GUEST_SPARSE_DISK_SIZE_PERCENTAGE = 95

    private val IS_EMULATOR: Boolean =
        {
            val deviceName = SystemProperties.get("ro.product.vendor.device", "")
            val cuttlefish = deviceName.startsWith("vsoc_")
            val goldfish = deviceName.startsWith("emu64")

            cuttlefish || goldfish
        }()

    fun getCurrentDnsServers(): List<String> {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return emptyList()
        val activeNetwork = cm.activeNetwork
        val lp = cm.getLinkProperties(activeNetwork)
        return lp?.dnsServers?.filterIsInstance<java.net.Inet4Address>()?.map { it.hostAddress }
            ?: emptyList()
    }
}

private class VmCallback(
    private val context: Context,
    private val vmName: String,
    private val vmState: MutableStateFlow<VmState>,
    private val guestAgentController: MutableStateFlow<GuestAgentController?>,
) : VirtualMachineCallback {
    private val TAG = "VmController"

    override fun onPayloadStarted(vm: VirtualMachine) {}

    override fun onPayloadReady(vm: VirtualMachine) {}

    override fun onPayloadFinished(vm: VirtualMachine, exitCode: Int) {}

    override fun onError(vm: VirtualMachine, errorCode: Int, message: String) {
        Log.e(TAG, "VM error: $message ($errorCode)")
        vmState.value = VmState.Error("VM error: $message")
        guestAgentController.value?.stop()
    }

    override fun onStopped(vm: VirtualMachine, reason: Int) {
        Log.i(TAG, "VM stopped. reason: $reason")
        // Give some time for Logger to catch up with the latest console output.
        Logger.waitForLoggingToFinish()
        val isExpectedStop = vmState.value == VmState.Stopping || vmState.value == VmState.Stopped
        if (
            reason == VirtualMachineCallback.STOP_REASON_SHUTDOWN ||
                (reason == VirtualMachineCallback.STOP_REASON_KILLED && isExpectedStop)
        ) {
            vmState.value = VmState.Stopped
        } else if (reason == VirtualMachineCallback.STOP_REASON_REBOOT) {
            if (Logger.isOomDetected(context, vmName)) {
                vmState.value = VmState.Error(VmController.OomException())
            } else {
                vmState.value = VmState.Rebooting
            }
        } else {
            Log.e(TAG, "VM stopped unexpectedly. reason: $reason")
            if (Logger.isOomDetected(context, vmName)) {
                vmState.value = VmState.Error(VmController.OomException())
            } else {
                vmState.value = VmState.Error("VM stopped unexpectedly: $reason")
            }
        }
        guestAgentController.value?.stop()
        VmController.unregisterNetworkCallback()
    }

    override fun onGuestAgentRegistered(vm: VirtualMachine, port: Int) {
        Log.d(TAG, "Guest agent registered on port $port. Imply AIDL connection")

        var guestAgentBinder: IBinder? = null
        try {
            guestAgentBinder = vm.connectToVsockServer(port.toLong())
        } catch (e: Exception) {
            vmState.value = VmState.Error("Failed to connect to guest agent", e)
            return
        }
        val guestAgent = IGuestAgent.Stub.asInterface(guestAgentBinder)

        var binder: IBinder? = null
        try {
            binder = guestAgent.getAgentExtension(IDebianService.DESCRIPTOR)
        } catch (e: Exception) {
            vmState.value = VmState.Error("Failed to get extension from guest agent", e)
            return
        }
        if (binder == null) {
            vmState.value = VmState.Error("getAgentExtension() shouldn't return null")
            return
        }
        val debian_service = IDebianService.Stub.asInterface(binder)

        val cid = vm.cid
        guestAgentController.value?.start(cid, guestAgent, debian_service)

        Log.d(TAG, "Guest agent ready")
        val dnsServers = VmController.getCurrentDnsServers()
        if (dnsServers.isNotEmpty()) {
            VmController.updateGuestDns(dnsServers)
        } else {
            Log.w(TAG, "No IPv4 DNS available at boot, skipping initial sync")
        }
    }
}

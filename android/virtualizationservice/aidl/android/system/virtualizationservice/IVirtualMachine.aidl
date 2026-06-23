/*
 * Copyright 2021 The Android Open Source Project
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
package android.system.virtualizationservice;

import android.system.virtualizationcommon.IGuestAgent;
import android.system.virtualizationservice.DisplayConfig;
import android.system.virtualizationservice.IVirtualMachineCallback;
import android.system.virtualizationservice.VirtualMachineDebugInfo;
import android.system.virtualizationservice.VirtualMachineDisplay;
import android.system.virtualizationservice.VirtualMachineState;

interface IVirtualMachine {
    /**
     * Encountered an unexpected error. This is an implementation detail and the client
     * can do nothing about it.
     * This is used as a Service Specific Exception.
     */
    const int ERROR_UNEXPECTED = -1;

    /** Get the CID allocated to the VM. */
    int getCid();

    /** Returns the current lifecycle state of the VM. */
    VirtualMachineState getState();

    /**
     * Register a Binder object to get callbacks when the state of the VM changes, such as if it
     * dies.
     */
    void registerCallback(IVirtualMachineCallback callback);

    /**
     * Unregister a previously registered callback.
     */
    void unregisterCallback(IVirtualMachineCallback callback);

    /** Starts running the VM. */
    void start();

    /**
     * Stops this virtual machine. Stopping a virtual machine is like pulling the plug on a real
     * computer; the machine halts immediately. Software running on the virtual machine is not
     * notified with the event.
     */
    void stop();

    /** Access to the VM's memory balloon. */
    boolean isMemoryBalloonEnabled();
    long getActualMemoryBalloonBytes();
    void setMemoryBalloon(long num_bytes);

    /** Open a vsock connection to the CID of the VM on the given port. */
    ParcelFileDescriptor connectVsock(int port);

    /**
     * Create an Accessor in libbinder that will open a vsock connection
     * to the CID of the VM on the given port.
     *
     * \param instance name of the service that the accessor is responsible for.
     *        This is the same instance that we expect clients to use when trying
     *        to get the service with the ServiceManager APIs.
     *
     * \return IBinder of the IAccessor on success, or throws a service specific exception
     *         on error. See the ERROR_* values above.
     */
    IBinder createAccessorBinder(String instance, int port);

    /** Set the name of the peer end (ptsname) of the host console. */
    void setHostConsoleName(in @utf8InCpp String pathname);

    /** Suspends the VM vcpus. */
    void suspend();

    /** Resumes the suspended VM vcpus. */
    void resume();

    /** Returns debug info for this virtual machine */
    VirtualMachineDebugInfo getDebugInfo();

    /**
     * Adds memory represented by the fd and offset to the guest IPA space at the given range
     * [rangeStart, rangeEnd).
     *
     * On success returns a unique id representing the memory shared with guest. This id can be
     * used to remove the memory from the guest using the removeMemoryFromGuest API below. Returns
     * a negative value on failure.
     */
    int addMemoryToGuest(in ParcelFileDescriptor fd, long offset, long rangeStart, long rangeEnd,
            boolean cacheable);

    /**
     * Removes the memory represented by memory_id from guest IPA space.
     * NOTE: This API must be called only after guest frees the memory using the
     * ARM_SMCCC_MEM_RELIQUINSH hypercall.
     */
    void removeMemoryFromGuest(int memory_id);

    /** Returns guest agent port */
    int getGuestAgentPort();

    /**
     * Adds a new display to the VM.
     *
     * @param config The configuration for the new display.
     */
    void addDisplay(in DisplayConfig config);

    /**
     * Removes a display from the VM.
     *
     * @param displayId The ID of the display to remove.
     */
    void removeDisplay(int displayId);

    /**
     * Returns the list of currently active displays.
     */
    VirtualMachineDisplay[] getDisplays();

    /**
     * Dynamically shares a host directory with the guest VM at runtime.
     *
     * @param path The absolute path on the host to share.
     * @return true if the path was successfully added to the allowlist.
     *         false if the path is invalid (e.g. not absolute).
     */
    boolean shareDirectory(in @utf8InCpp String path);

    /**
     * Dynamically unshares a host directory with the guest VM at runtime.
     *
     * @param path The absolute path on the host to unshare (e.g.
     *         /storage/emulated/0/Download/Music).
     * @return true if the path was explicitly shared and is now removed.
     *         false if the path was not explicitly shared.
     */
    boolean unshareDirectory(in @utf8InCpp String path);

    /**
     * Attaches a USB device (already opened as a file descriptor) to the running VM via the
     * crosvm control socket. The host-side socket cannot be reached from outside the per-VM
     * process (its owner is the app uid), so the system-level USB watcher in
     * virtualizationservice opens the /dev/bus/usb/.../ node and hands it off here.
     */
    void attachUsbDevice(in ParcelFileDescriptor deviceFd);

    /**
     * Detaches any USB devices currently attached to this VM whose vendor and product IDs
     * match. virtualizationservice calls this before each attach so that crosvm's emulated
     * XHCI hub releases ports held by stale fds (cable yanked, moved to a different host
     * port, or a kernel re-enumeration created a new devnum). Without this, every plug
     * event consumes a fresh port until the hub's port pool is exhausted.
     *
     * Best-effort: missing ports / mismatched IDs are silently ignored.
     */
    void detachUsbDevicesByVidPid(int vendorId, int productId);
}

/*
 * Copyright 2022 The Android Open Source Project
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
package android.system.virtualizationservice_internal;

import android.system.virtualizationcommon.Atom;
import android.system.virtualizationcommon.Certificate;
import android.system.virtualizationservice.AssignableDevice;
import android.system.virtualizationservice.AssignableDeviceSelector;
import android.system.virtualizationservice.IVirtualMachine;
import android.system.virtualizationservice.VirtualMachineDebugInfo;
import android.system.virtualizationservice_internal.IAssignableDeviceGuard;
import android.system.virtualizationservice_internal.IGlobalVmContext;

interface IVirtualizationServiceInternal {
    /**
     * Removes the memlock rlimit of the calling process.
     *
     * The SELinux policy only allows this to succeed for virtmgr callers.
     */
    void removeMemlockRlimit();

    parcelable VmContext {
        int cid;
        String tempDir;
    }

    /**
     * Allocates global context for a new VM.
     *
     * This allocates VM's globally unique resources such as the CID.
     */
    VmContext allocateVmContext();

    /**
     * Registers a new VirtualMachine object into this global registry, for accounting purpose.
     */
    void registerVirtualMachine(int cid, IVirtualMachine vm);

    /**
     * Unregisters the VirtualMachine object
     */
    void unregisterVirtualMachine(int cid);

    /** Forwards an atom to statsd. */
    void forwardAtom(in Atom atom, in int requesterUid, in String vmIdentifier);

    /** Get a list of all on device VMs. */
    VirtualMachineDebugInfo[] debugListVms();

    /**
     * Requests a certificate chain for the provided certificate signing request (CSR).
     *
     * @param csr The certificate signing request.
     * @param requesterUid The UID of the app that requests remote attestation. The client VM to be
     *                     attested is owned by this app.
     *                     The uniqueness of the UID ensures that no two VMs owned by different apps
     *                     are able to correlate keys.
     * @param testMode Whether the request is for testing purposes.
     * @return A sequence of DER-encoded X.509 certificates that make up the attestation
     *         key's certificate chain. The attestation key is provided in the CSR.
     */
    Certificate[] requestAttestation(in byte[] csr, int requesterUid, in boolean testMode);

    /**
     * Provisions a key pair for the VM attestation testing, a fake certificate will be
     * associated to the fake key pair when the VM requests attestation in testing mode.
     *
     * The provisioned key pair will be used in the subsequent call to {@link #requestAttestation}
     * with testMode set to true.
     */
    void enableTestAttestation();

    /**
     * Returns {@code true} if the pVM remote attestation feature is supported
     */
    boolean isRemoteAttestationSupported();

    /**
     * Get a list of assignable devices.
     */
    AssignableDevice[] getAssignableDevices();

    /**
     * Prepare given devices for assignment.
     *
     * @param devices selectors of devices to prepare.
     * @return a list of IAssignableDeviceGuard.
     */
    IAssignableDeviceGuard[] prepareAssignableDevices(in AssignableDeviceSelector[] devices);

    /** Returns a read-only file descriptor of the VM DTBO file. */
    ParcelFileDescriptor getDtboFile();

    /**
     * Allocate an instance_id to the (newly created) VM.
     */
    byte[64] allocateInstanceId();

    /**
     * Notification that state associated with a VM should be removed.
     *
     * @param instanceId The ID for the VM.
     */
    void removeVmInstance(in byte[64] instanceId);

    /**
     * Notification that ownership of a VM has been claimed by the caller.  Note that no permission
     * checks (with respect to the previous owner) are performed.
     *
     * @param instanceId The ID for the VM.
     */
    void claimVmInstance(in byte[64] instanceId);

    // TODO(b/330257000): Remove these functions when a display service is running with binder RPC.
    void setDisplayService(int cid, IBinder displayService);
    IBinder waitDisplayService(int cid);

    /**
     * Create TAP network interface for a VM.
     * @param suffix of network interface name.
     * @return file descriptor of the TAP network interface.
     */
    ParcelFileDescriptor createTapInterface(String ifaceNameSuffix);

    /**
     * Delete TAP network interface created for a VM.
     * @param file descriptor of the TAP network interface.
     */
    void deleteTapInterface(in ParcelFileDescriptor tapFd);

    /**
     * Open a USB device for VM passthrough.
     * @param vendorProduct vendor:product hex string (e.g. "18d1:27a7").
     * @return read/write file descriptor of the USB device.
     */
    ParcelFileDescriptor openUsbDevice(String vendorProduct);

    /**
     * Register a list of USB vendor:product specs for hot-plug auto-attach to the VM with the
     * given {@code cid}. Any currently-plugged matches are attached immediately; later plug
     * events are attached as they arrive. Pass an empty array (or call with null) to disable.
     *
     * Cleanup is automatic when the VM's DeathRecipient fires.
     *
     * @param cid the VM's CID.
     * @param vendorProductSpecs vendor:product hex strings (e.g. ["18d1:27a7"]).
     */
    void registerUsbWatcher(in int cid, in @nullable String[] vendorProductSpecs);

    /**
     * Account the caller for the corresponding Secretkeeper entry.
     * @param id Identifier for the secret held in Secretkeeper for the caller
     */
    void claimSecretkeeperEntry(in byte[64] id);

    /**
     * Starts or stop adbd inside the VM with given {@code cid}.
     *
     * This method is protected by the DEBUG_VIRTUAL_MACHINE permission.
     */
    void startOrStopAdbd(in int cid, in boolean start);
}

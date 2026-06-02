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

import android.system.virtualizationservice.AudioConfig;
import android.system.virtualizationservice.CpuOptions;
import android.system.virtualizationservice.CustomMemoryBackingFile;
import android.system.virtualizationservice.DeviceAssignmentConfig;
import android.system.virtualizationservice.DiskImage;
import android.system.virtualizationservice.DisplayConfig;
import android.system.virtualizationservice.GpuConfig;
import android.system.virtualizationservice.InputDevice;
import android.system.virtualizationservice.SharedPath;
import android.system.virtualizationservice.SmbiosOptions;
import android.system.virtualizationservice.UsbConfig;

/** Raw configuration for running a VM. */
parcelable VirtualMachineRawConfig {
    /** Name of VM */
    String name;

    /**
     * Id of the VM instance
     *
     * See AVirtualMachineRawConfig_setInstanceId for details.
     */
    byte[64] instanceId;

    /** Name of the OS */
    String osName;

    /** The kernel image, if any. */
    @nullable ParcelFileDescriptor kernel;

    /** The initial ramdisk for the kernel, if any. */
    @nullable ParcelFileDescriptor initrd;

    /**
     * Parameters to pass to the kernel. As far as the VMM and boot protocol are concerned this is
     * just a string, but typically it will contain multiple parameters separated by spaces.
     */
    @nullable @utf8InCpp String params;

    /**
     * The bootloader to use. If this is supplied then the kernel and initrd must not be supplied;
     * the bootloader is instead responsibly for loading the kernel from one of the disks.
     */
    @nullable ParcelFileDescriptor bootloader;

    /** The pflash images, if any. */
    ParcelFileDescriptor[] pflash;

    /** Disk images to be made available to the VM. */
    DiskImage[] disks;

    /** Shared paths between host and guest */
    SharedPath[] sharedPaths;

    /** Whether the VM should be a protected VM. */
    boolean protectedVm;

    /** The custom VM firmware, used by protected and non-protected VMs */
    @nullable ParcelFileDescriptor customPvmfw;

    /** The amount of RAM to give the VM, in MiB. 0 or negative to use the default. */
    int memoryMib;

    /** The amount of swiotlb to give the VM, in MiB. 0 or negative to use the default. */
    int swiotlbMib;

    /** The vCPU options that will be generated for the VM. */
    CpuOptions cpuOptions;

    /**
     * A version or range of versions of the virtual platform that this config is compatible with.
     * The format follows SemVer.
     */
    @utf8InCpp String platformVersion;

    /**
     * Port at which crosvm will start a gdb server to debug guest kernel.
     * If set to zero, then gdb server won't be started.
     */
    int gdbPort = 0;

    /**
     *  Ask the kernel for transparent huge-pages (THP). This is only a hint and
     *  the kernel will allocate THP-backed memory only if globally enabled by
     *  the system and if any can be found. See
     *  https://docs.kernel.org/admin-guide/mm/transhuge.html
     */
    boolean hugePages;

    /** Configuration for device assignment. */
    DeviceAssignmentConfig deviceAssignmentConfig;

    @nullable DisplayConfig displayConfig;

    /** List of input devices to the VM */
    InputDevice[] inputDevices;

    /** Whether the VM should have network feature. */
    boolean networkSupported;

    /** The serial device for VM console input. */
    @nullable @utf8InCpp String consoleInputDevice;

    /** Enable boost UClamp for less variance during testing/benchmarking */
    boolean boostUclamp;

    @nullable GpuConfig gpuConfig;

    @nullable AudioConfig audioConfig;

    boolean balloon;

    /**
     * Requires an opt-in for pVMs because guests are likely to probe for and
     * automatically use it even if they are missing the necessary driver
     * changes to share the ITS tables with the host, resulting in failure.
     */
    boolean allowVgicItsInPvm;

    /** Enable or disable USB passthrough support */
    @nullable UsbConfig usbConfig;

    /** List of tee services this VM wants to access */
    String[] teeServices;

    /**
     * Set whether to use an alternate, hypervisor-specific authentication method for protected
     * VMs.
     */
    boolean enableHypervisorSpecificAuthMethod;

    /**
     * Custom client-provided DTBO, applied to the guest device tree
     * @deprecated Reserved for hypervisor-specific VMs, should NOT be used.
     */
    @nullable ParcelFileDescriptor deviceTreeOverlay;

    /** Custom memfds for a subset of guest memory */
    CustomMemoryBackingFile[] customMemoryBackingFiles;

    /** List of host services this VM wants to access */
    String[] hostServices;

    @nullable SmbiosOptions smbiosOptions;

    /**
     * Allow crash kernel for debuggable VMs.
     *
     * This is only valid if the VM debug level is higher than NONE.
     */
    boolean ramdump = true;

    /**
     * Name of the profile for this VM.
     *
     * The VM profile provides a grouping of VM properties (for now only scheduling related) that
     * can be overridden by OEM/SoC. See android/virtmgr/src/vm_profiles.rs for full documentation.
     */
    @nullable String profileName;

    /**
     * Whether the VM should be a client of Secretkeeper. This enables keeping secrets
     * when the VM is updated, if possible.
     */
    boolean enableSecretkeeper = true;
}

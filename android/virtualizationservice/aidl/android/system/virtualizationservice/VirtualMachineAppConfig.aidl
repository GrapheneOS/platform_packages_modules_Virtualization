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

import android.system.virtualizationcommon.IEncryptedStoreKEK;
import android.system.virtualizationservice.AssignableDeviceSelector;
import android.system.virtualizationservice.CpuOptions;
import android.system.virtualizationservice.VirtualMachinePayloadConfig;

/** Configuration for running an App in a VM */
parcelable VirtualMachineAppConfig {
    /** Name of VM */
    String name;

    /**
     * Id of the VM instance
     *
     * See AVirtualMachineRawConfig_setInstanceId for details.
     */
    byte[64] instanceId;

    /** Main APK */
    ParcelFileDescriptor apk;

    /** idsig for an APK */
    ParcelFileDescriptor idsig;

    /** Idsigs for the extra APKs. Must match with the extra_apks in the payload config. */
    List<ParcelFileDescriptor> extraIdsigs;

    /**
     * Tenant APKs. Must match with the tenant in the payload config, FD is required as otherwise
     * virtmgr may not have access to open the file
     */
    List<ParcelFileDescriptor> tenantApks;

    /** Idsigs for the tenant APKs. Must match with the tenant in the payload config. */
    List<ParcelFileDescriptor> tenantIdsigs;

    /** instance.img that has per-instance data */
    ParcelFileDescriptor instanceImage;

    /**
     * This backs the persistent, encrypted storage in vm.
     * It also comes with some integrity guarantees.
     * Note: Storage is an optional feature
     */
    @nullable ParcelFileDescriptor encryptedStorageImage;

    union Payload {
        /**
         * Path to a JSON file in an APK containing the configuration.
         *
         * <p>Setting this field requires android.permission.USE_CUSTOM_VIRTUAL_MACHINE
         */
        @utf8InCpp String configPath;

        /**
         * Configuration provided explicitly.
         */
        VirtualMachinePayloadConfig payloadConfig;
    }

    /** Detailed configuration for the VM, specifying how the payload will be run. */
    Payload payload;

    /**
     * Name of the OS to run the payload. Currently "microdroid" and
     * "microdroid_gki-android14-6.1" is supported.
     *
     * <p>Setting this field to a value other than "microdroid" requires
     * android.permission.USE_CUSTOM_VIRTUAL_MACHINE
     */
    @utf8InCpp String osName = "microdroid";

    enum DebugLevel {
        /** Not debuggable at all */
        NONE,
        /**
         * Fully debuggable. All logs are shown, kernel messages are shown, and adb shell is
         * supported
         */
        FULL,
    }

    /** Debug level of the VM */
    DebugLevel debugLevel = DebugLevel.NONE;

    /** Whether the VM should be a protected VM. */
    boolean protectedVm;

    /**
     * The amount of RAM to give the VM, in MiB. If this is 0 or negative then it will default to
     * the value in microdroid.json, if any, or the crosvm default.
     */
    int memoryMib;

    /** The vCPU options that will be generated for the VM. */
    CpuOptions cpuOptions;

    /**
     * Encapsulates parameters that require android.permission.USE_CUSTOM_VIRTUAL_MACHINE.
     */
    parcelable CustomConfig {
        /**
         * If specified, boot Microdroid VM with the given kernel.
         *
         */
        @nullable ParcelFileDescriptor customKernelImage;

        /**
         * Port at which crosvm will start a gdb server to debug guest kernel.
         * If set to zero, then gdb server won't be started.
         *
         */
        int gdbPort = 0;

        /** A disk image containing vendor specific modules. */
        @nullable ParcelFileDescriptor vendorImage;

        /** List of devices to be assigned */
        AssignableDeviceSelector[] devices;

        /**
         * Whether the VM should be able to keep its secret when updated, if possible. This
         * should rarely need to be set false.
         */
        boolean wantUpdatable = true;

        /** Whether the VM should have network feature. */
        boolean networkSupported;

        /** Additional parameters to pass to the VM's kernel cmdline. */
        String[] extraKernelCmdlineParams;

        /** List of tee services this VM wants to access */
        String[] teeServices;
    }

    /** Configuration parameters guarded by android.permission.USE_CUSTOM_VIRTUAL_MACHINE */
    @nullable CustomConfig customConfig;

    /**
     *  Ask the kernel for transparent huge-pages (THP). This is only a hint and
     *  the kernel will allocate THP-backed memory only if globally enabled by
     *  the system and if any can be found. See
     *  https://docs.kernel.org/admin-guide/mm/transhuge.html
     */
    boolean hugePages;

    /** Enable boost UClamp for less variance during testing/benchmarking */
    boolean boostUclamp;

    /** List of host services this VM wants to access */
    String[] hostServices;

    /**
     * Whether microdroid_manager should delay setup of encrypted store until later.
     * If this is set to true, payload is expected to tell microdroid_manager when to do the
     * setup.
     */
    boolean shouldDelayEncryptedStoreSetup;

    /**
     * KEK used to set up the encrypted store or {@code null} if encrypted store uses default mode.
     */
    @nullable IEncryptedStoreKEK encryptedStoreKEK;

    /**
     * Whether to automatically start adbd during boot.
     *
     * For non-debuggable VMs this field is ignored.
     */
    boolean autoStartAdbd = false;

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
}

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
package com.android.microdroid.testservice;

import com.android.microdroid.testservice.IAppCallback;

/**
 * This is the service exposed by the test payload, called by the test app.
 * @hide
 */
interface ITestService {
    const long PORT = 5678;
    /* Some tests run multiple instances of ITestService on different vsock ports */
    const long ALTERNATE_PORT = 5679;

    const long ECHO_REVERSE_PORT = 0x80000001L; // Deliberately chosen to be > 2^31, < 2^32

    /* add two integers. */
    int addInteger(int a, int b);

    /* read a system property. */
    String readProperty(String prop);

    /* get a VM instance secret, this is _only_ done for testing. */
    byte[] insecurelyExposeVmInstanceSecret();

    /* get the VM's attestation secret, this is _only_ done for testing. */
    byte[] insecurelyExposeAttestationCdi();

    /* get the VM's boot certificate chain (BCC). */
    byte[] getBcc();

    /* get the APK contents path. */
    String getApkContentsPath();

    /* get the encrypted storage path. */
    String getEncryptedStoragePath();

    /* get the size of the encrypted storage in bytes. */
    long getEncryptedStorageSize();

    /* start a simple vsock server on ECHO_REVERSE_PORT that reads a line at a time and echoes
     * each line reverse.
     */
    void runEchoReverseServer();

    /** Returns a mask of effective capabilities that the process running the payload binary has. */
    String[] getEffectiveCapabilities();

    /* Return the uid of the process running the binary. */
    int getUid();

    /* write the content into the specified file. */
    void writeToFile(String content, String path);

    /* get the content of the specified file. */
    String readFromFile(String path);

    /* get file permissions of the give file by stat'ing it */
    int getFilePermissions(String path);

    /** Returns flags for the given mountPoint. */
    int getMountFlags(String mountPoint);

    /** Returns page size of the VM. */
    int getPageSize();

    /** Returns the number of CPUs available. */
    int getNumCpus();

    /**
     * Consumes memory to test cgroup memory reclaiming.
     *
     * @param sizeBytes The number of bytes to consume.
     */
    void consumeMemory(int sizeBytes);

    /** Requests the VM to asynchronously call appCallback.setVmCallback() */
    void requestCallback(IAppCallback appCallback);

    /** Read a line from /dev/console */
    String readLineFromConsole();

    /**
     * Read payload's rollback protected data. The `AVmAccessRollbackProtectedSecretStatus` is
     * wrapped as service_specific error in case of failure. This is _only_ used for testing.
     */
    byte[32] insecurelyReadPayloadRpData();

    /**
     * Request VM to write payload's rollback protected data. The
     * `AVmAccessRollbackProtectedSecretStatus` is wrapped as service_specific error in case of
     * failure. This is _only_ used for testing.
     */
    void insecurelyWritePayloadRpData(in byte[32] data);

    /**
     * Request the service to exit, triggering the termination of the VM. This may cause any
     * requests in flight to fail.
     */
    oneway void quit();

    /**
     * Checks whether the VM instance is new - i.e., if this is the first run of an instance.
     *
     * @return true on the first boot of the instance & false on subsequent boot.
     */
    boolean isNewInstance();

    /**
     * Checks that libicu is accessible to the payload that has com.android.i18n APEX mounted.
     */
    void checkLibIcuIsAccessible();

    /**
     * Sets the sysprop to tell microdroid_manager to setup the encrypted store.
     * This method is used for testing the delay encrypted store setup feature.
     */
    void requestEncryptedStoreSetup();

    /**
     * Returns the hostname of the VM.
     */
    String getHostname();

    /**
     * Tests the AVmPayload_mountEncryptedAssets API.
     *
     * This method calls the underlying C API to mount an encrypted asset image
     * located at the given path within the APK's assets.
     *
     * @param path The relative path to the encrypted image file within the APK assets.
     * @return The mount point path on success.
     */
    String mountEncryptedAssets(String path);

    /* Returns the SELinux context of the process running the binary. */
    String getselinuxdomain();

    /**
     * Starts an RPC server on a Unix Domain Socket (UDS) in the payload on a separate thread.
     *
     * @param data The data to return when the client calls the `getMessage` method.
     */
    void startUdsServerWithData(String data);

    /**
     * Connects to the UDS RPC server and returns the data from it.
     *
     * @return The data received from the server.
     */
    String startUdsClientAndGetData();

    /**
     * Returns the absolute path to the per-user encrypted storage directory.
     *
     * @param userId The Linux user ID for whom the storage path is requested.
     * @return The absolute path to the storage directory.
     */
    String getPerUserEncryptedStoragePath(int userId);

    /**
     * Blocks until the user storage reaches the specified lifecycle state.
     *
     * @param target_state The target storage state to wait for.
     */
    void waitForStorageState(int target_state);

    /**
     * Returns the owner UID of the specified file.
     *
     * @param path The absolute path to the file.
     * @return The owner UID of the file.
     */
    int getFileOwnerUid(String path);

    /**
     * Returns the owner GID of the specified file.
     *
     * @param path The absolute path to the file.
     * @return The owner GID of the file.
     */
    int getFileOwnerGid(String path);

    /**
     * Returns true if /sys/devices/system/cpu/cpufreq/policy0 directory exists.
     */
    boolean hasCpufreqPolicy0();

    /**
     * Returns the kernel release of the VM.
     */
    String getKernelRelease();
}

/*
 * Copyright 2026 The Android Open Source Project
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

package com.android.trusty.vm.benchmarks;

class TrustyJni {
    public static final long BOOT_ERROR_BOOT = -1L;
    public static final long BOOT_ERROR_RPC_REGISTRATION = -2L;
    public static final long BOOT_ERROR_JNI = -3L;
    public static final long RPC_SERVICE_ERROR = -4L;

    static {
        System.loadLibrary("trusty_vm_benchmarks_jni");
        init();
    }

    /** Initializes logger */
    public static native void init();

    /**
     * Boots the vm using kernel image
     *
     * @param trustyKernelImage path where trusty kernel image is located.
     * @param rpcServiceConfig path where rpc service configs are present.
     * @param vmName name of vm.
     * @return positive value denoting time taken(in ms) for vm to be up, 0 if vm boots up with no
     *     rpc binder registration, BOOT_ERROR_BOOT if vm fails to boot, BOOT_ERROR_RPC_REGISTRATION
     *     if rpc binder registration fails, or BOOT_ERROR_JNI for jni errors.
     */
    public static native long bootVm(
            String trustyKernelImage, String rpcServiceConfig, String vmName);

    /**
     * Get echo latency to rpc service
     *
     * @return latency of round trip echo message to rpc service, 0 if service is not available,
     *     RPC_SERVICE_ERROR if some other error
     */
    public static native long hostVmRpcBinderEchoLatency(int payloadSize);

    /**
     * Shuts the vm down
     *
     * @return true if vm shuts down successfully
     */
    public static native boolean shutdownVm();
}

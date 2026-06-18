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

/** Configuration for launching a VM */
public class TrustyVmLauncherConfig {
    public final String kernelPath;
    public final String rpcServiceConfigPath;
    public final String vmName;

    public TrustyVmLauncherConfig(String kernelPath, String rpcServiceConfigPath, String vmName) {
        this.kernelPath = kernelPath;
        this.rpcServiceConfigPath = rpcServiceConfigPath;
        this.vmName = vmName;
    }

    public static final TrustyVmLauncherConfig SECURITY_VM =
            new TrustyVmLauncherConfig(
                    "/data/local/tmp/trusty_vm/trusty_security_vm.elf",
                    "/data/local/tmp/trusty_vm/security_vm_rpc_service_config.json",
                    "trusty_security_vm");
}

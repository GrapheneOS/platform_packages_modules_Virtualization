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
package android.system.virtualmachineservice;

/**
 * Reduced version of virtualmachineservice/IVirtualMachineService.aidl for non-microdroid target
 * @hide
 */
interface IVirtualMachineService {
    /**
     * Registers IGuestAgent. The service will connect back to the guest agent
     * on the provided port. We don't pass the IGuestAgent interface directly
     * to allow the guest agent to be served from a different process.
     *
     * @param port The vsock port number used by guest to serve agent service.
     *
     * The transaction ID should be matched with the one in
     * virtualmachineservice/IVirtualMachineService.aidl
     */
    void registerGuestAgent(int port) = 1;
}

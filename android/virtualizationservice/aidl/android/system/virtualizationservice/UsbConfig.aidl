/*
 * Copyright 2024 The Android Open Source Project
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

parcelable UsbConfig {
    /** Enable the USB controller */
    boolean controller;
    /**
     * USB devices to passthrough into the VM, specified as "vendorId:productId" hex strings
     * (e.g. "18d1:4ee7" for an Android device in ADB mode). The host device is looked up via
     * /sys/bus/usb/devices and attached via the crosvm control socket at VM startup.
     */
    @nullable String[] devices;
}

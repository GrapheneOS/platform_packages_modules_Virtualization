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
package android.system.virtualizationservice;

/**
 * Defines the criteria used to identify an AssignableDevice for assignment to a virtual machine.
 */
@RustDerive(Clone=true)
union AssignableDeviceSelector {
    /** DTBO label of the device, e.g. gpu */
    String byLabel;

    /** Absolute sysfs path to the device, e.g. /sys/bus/platform/devices/1c00000.pinctrl */
    String byPath;
}

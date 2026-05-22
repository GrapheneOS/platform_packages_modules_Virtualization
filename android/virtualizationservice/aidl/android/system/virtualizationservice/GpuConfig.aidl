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

parcelable GpuConfig {
    @nullable String backend;
    @nullable String[] contextTypes;
    @nullable String pciAddress;
    @nullable String rendererFeatures;
    boolean rendererUseEgl = false;
    boolean rendererUseGles = false;
    boolean rendererUseGlx = false;
    boolean rendererUseSurfaceless = false;
    boolean rendererUseVulkan = false;

    /**
     * Direct Wayland socket File Descriptor.
     * Providing this unconditionally enables the 'cross-domain' context type.
     */
    @nullable ParcelFileDescriptor waylandSocketFd;
}

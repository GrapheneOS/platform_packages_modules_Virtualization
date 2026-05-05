# Copyright (C) 2026 The Android Open Source Project
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#      http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the Licensed.

# This file maps the TRUSTY_SYSTEM_VM make variables to Soong config
# variables. This allows the build system to conditionally enable
# the Trusty system VM.
ifeq ($(TRUSTY_SYSTEM_VM), enabled_with_placeholder_trusted_hal)
  $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, true)
endif

ifeq ($(findstring enabled, $(TRUSTY_SYSTEM_VM)), enabled)
  $(call soong_config_set_bool, trusty_system_vm, enabled, true)
  $(call soong_config_set, trusty_system_vm, buildtype, $(TARGET_BUILD_VARIANT))
endif

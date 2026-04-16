# Security VM Payload

## Component Overview

**Trusty Makefiles:**
`trusty/device/arm/generic-arm64/project/vm-arm64-security*.mk` (and related
files)

**Soong Rules:** `trusty/vendor/google/aosp/scripts/Android.bp`

The Security VM Payload is comprised a complete binary image, containing the
operating system (Trusty OS) kernel, as well as the user space Trusted
Applications (TAs) (Keymint TA, Gatekeeper TA, AuthMgrFE TA).

## Key Files & Structure

### 1. Project Configuration (Makefiles)

*   **Path:** `trusty/device/arm/generic-arm64/project/vm-arm64-security-*.mk`
*   **Purpose:** Defines the Trusty kernel configuration, included modules, and
    Trusted Applications.
*   **Key Variables:**
    *   `TRUSTY_VM_ENABLE_AUTHMGR_VIA_VSOCK`: Enables authentication manager
        over vsock.
    *   `TRUSTY_VM_INCLUDE_KEYMINT`: Enables all the incoming vsock ports for
        the Keymint TA.
    *   `TRUSTY_VM_INCLUDE_GATEKEEPER`: Enables all the incoming vsock ports for
        the Gatekeeper TA.
    *   `TRUSTY_BUILTIN_USER_TASKS`: Lists the TAs to be compiled into the
        image.

### 2. Soong Integration (Android.bp)

*   **Path:** `trusty/vendor/google/aosp/scripts/Android.bp`
*   **Module Type:** `genrule` (wrapping `build_trusty` python script)
*   **Output:** `trusty_security_vm_unsigned.bin` (arm64) or `.elf` (x86_64).
*   **Soong Variables:**
    *   `trusty_system_vm.placeholder_trusted_hal`: Selects makefile flavor with
        placeholder/mock HALs.
    *   `trusty_system_vm.buildtype`: Selects user/userdebug/eng variant.

### 3. Installation

The compiled payload is signed and then installed via `prebuilt_etc` as
`/system_ext/etc/trusty_vm/trusty_security_vm.elf`

See [VM payload preparation](../trusty_vm.md#vm-payload-preparation) for details
on the image signing process.

## Architecture Details

The payload is a specialized Trusty build configured for virtualization. Unlike
bare-metal Trusty (running in TEE/Secure World), this version communicates with
the host Android system primarily via `virtio-vsock` rather than shared
memory/SMC calls, allowing it to run as a standard pKVM (Protected KVM) guest.

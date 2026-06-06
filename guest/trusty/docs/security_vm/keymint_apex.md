# KeyMint Vendor APEX

## Component Overview

**Path:** `device/generic/trusty/apex/com.android.hardware.keymint`

**APEX Root Name:** `com.android.hardware.keymint`

The KeyMint Vendor APEX is the mechanism used to abstract and deliver the
KeyMint implementation. By using Vendor APEX modules, the system can ship
multiple implementations (e.g., TEE vs. VM) and select the active one at boot
time without modifying the vendor or system images.

## APEX Variants

### 1. `com.android.hardware.keymint.trusty_tee`

*   **Purpose:** Standard implementation backed by Trusty running in TEE (Secure
    World).
*   **Contents:**
    *   `android.hardware.security.keymint-service.rust.trusty` (HAL binary)
    *   `android.hardware.security.keymint-service.rust.trusty.xml` (VINTF
        fragment)

### 2. `com.android.hardware.keymint.trusty_system_vm`

*   **Purpose:** Implementation backed by the Security VM.
*   **Contents:**
    *   `android.hardware.security.keymint-service.trusty_system_vm` (HAL
        binary)
    *   `android.hardware.security.keymint-service.trusty_system_vm.xml` (VINTF
        fragment)
    *   (Optional) Placeholder shared secret HAL if enabled.

## Selection Mechanism

The system selects which APEX to mount using the
`ro.boot.vendor.apex.com.android.hardware.keymint` property.

*   Value `com.android.hardware.keymint.trusty_tee` -> Mounts the TEE APEX.

*   Value `com.android.hardware.keymint.trusty_system_vm` -> Mounts the VM APEX.

This value is usually set by the bootloader via the kernel command line
(`androidboot.vendor.apex...`) or configured in the `device.mk`.

The approach of deploying the pVM solution via vendor APEX makes it easy for
OEMs to switch from the TEE vendor APEX to the pVM vendor APEX, without the need
to recompile the vendor or system image.

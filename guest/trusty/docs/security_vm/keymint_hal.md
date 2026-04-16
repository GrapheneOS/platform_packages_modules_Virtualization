# KeyMint HAL

## Component Overview

**Path:** `system/core/trusty/keymint`

**Binary Name:** `android.hardware.security.keymint-service.trusty_system_vm`
(VM)

The KeyMint HAL is the Android Hardware Abstraction Layer implementation for
KeyMint. It acts as the interface between the Android framework (Keystore2) and
the Trusted Application running in Trusty (either in TEE or Security VM).

## Implementations

### 1. Legacy TEE (Trusty TEE)

*   **Module:** `android.hardware.security.keymint-service.rust.trusty`
*   **Location:** `/vendor/bin/hw/`
*   **Target:** Communicates with Trusty running in the TEE (Secure World) via
    kernel drivers (e.g., `/dev/trusty-ipc-dev`).
*   **Usage:** Traditional secure hardware implementation.

### 2. Security VM (Trusty VM)

*   **Module:** `android.hardware.security.keymint-service.trusty_system_vm`
*   **Location:** `/system_ext/bin/hw/`
*   **Target:** Communicates with the Trusty VM payload via `virtio-vsock`.
*   **Features:**
    *   `vm_rot_nonsecure`: Used when Root of Trust is not hardware-backed
        (e.g., placeholder HALs).
    *   `vm_reprovisioning_via_hal`: Allows reprovisioning via HAL properties
        (for testing).

## Architecture

The HAL uses `libtrusty-rs` or `android.trusty.commservice-rust` to establish a
channel to the KeyMint TA.

*   **TEE Path:** Direct kernel IPC to TEE driver.

*   **VM Path:** Connects to the Keymint accessor services exposed by the
    security_vm launcher in order to obtain access to the Keymint services in
    the security_vm.

## VINTF Configuration

Each HAL provides a VINTF fragment XML (e.g.,
`android.hardware.security.keymint-service.trusty_system_vm.xml`) declaring the
supported HAL interface versions (e.g., `android.hardware.security.keymint`
V1-V3). These fragments are packaged into the APEX.

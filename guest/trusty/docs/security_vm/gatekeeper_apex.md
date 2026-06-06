# Gatekeeper Vendor APEX

## Component Overview

**Path:** `device/generic/trusty/apex/com.android.hardware.gatekeeper`

**APEX Root Name:** `com.android.hardware.gatekeeper`

The Gatekeeper Vendor APEX enables the dynamic selection of the Gatekeeper
implementation at boot time. Like KeyMint, Gatekeeper provides multiple security
backends (TEE vs. VM), and the APEX mechanism isolates these implementations,
allowing a single Vendor Image to boot with the appropriate backend.

## APEX Variants

### 1. `com.android.hardware.gatekeeper.trusty_tee`

*   **Purpose:** Standard Gatekeeper implementation backed by the Trusty TEE
    (Secure World).

*   **Contents:**

    *   `android.hardware.gatekeeper-service.trusty.xml` (VINTF fragment that
        advertises the `trusty_tee` Gatekeeper service to the framework).

*   **Notes:** The HAL binary (`android.hardware.gatekeeper-service.trusty_tee`)
    itself is built into `/vendor/bin/hw/` and its `init` service checks for
    this APEX being selected before starting.

### 2. `com.android.hardware.gatekeeper.trusty_security_vm`

*   **Purpose:** Gatekeeper implementation backed by the Trusty Security VM.

*   **Contents:**

    *   `android.hardware.gatekeeper-service.security_vm.xml` (VINTF fragment
        advertising the VM-backed Gatekeeper service).

*   **Notes:** For the VM implementation, the Gatekeeper HAL operates as an RPC
    service directly from the VM itself. The `trusty_security_vm_launcher`
    parses the `security_vm_rpc_services.json` to publish the service to
    `servicemanager`.

## Selection Mechanism

The system determines which APEX to mount via the
`ro.boot.vendor.apex.com.android.hardware.gatekeeper` system property.

*   **TEE Selection:**
    `ro.boot.vendor.apex.com.android.hardware.gatekeeper=com.android.hardware.gatekeeper.trusty_tee`
    mounts the TEE APEX.

*   **VM Selection:**
    `ro.boot.vendor.apex.com.android.hardware.gatekeeper=com.android.hardware.gatekeeper.trusty_security_vm`
    mounts the VM APEX.

This value is usually set by the bootloader via the kernel command line
(`androidboot.vendor.apex...`) or configured in the `device.mk`.

The approach of deploying the pVM solution via vendor APEX makes it easy for
OEMs to switch from the TEE vendor APEX to the pVM vendor APEX, without the need
to recompile the vendor or system image.

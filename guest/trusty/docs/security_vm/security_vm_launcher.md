# Security VM Launcher

## Component Overview

**Path:** `packages/modules/Virtualization/guest/trusty/security_vm/launcher/`
**Binary Name:** `trusty_security_vm_launcher`

The Security VM Launcher is a native Android service (written in Rust)
responsible for managing the lifecycle of the Security VM. It acts as the bridge
between the Android init system and the `VirtualizationService`.

## Key Files

*   **`src/main.rs`:** The main entry point of the launcher. It uses
    `libvmclient` to connect to `VirtualizationService` and request the launch
    of the VM.
*   **`security_vm_launcher-*.rc`:** Android init script that defines the
    service. It ensures the launcher starts at the appropriate boot stage.
*   **`security_vm_rpc_services.json`:** Configuration file listing the RPC
    services provided by the VM.

## Functionality

1.  **Startup:** Triggered by `init`.
2.  **VM Configuration:** Reads configuration to determine VM parameters
    (memory, vCPUs).
3.  **Launch:** Connects to `VirtualizationService` via Binder.
4.  **Payload Loading:** Provide the VM payload (the Trusty OS image) to the
    hypervisor.
5.  **Instance ID:** Manages the VM instance ID, crucial for attestation and key
    derivation (see [Instance Id](../trusty_vm.md#instance-id))
6.  **Service Registration:** Registers the accessor services with the Android
    service manager so other clients (like KeyMint HAL) can discover the AIDL
    services exposed by the pVM (see
    [RPC Services Config](../trusty_vm.md#rpc-services-config))

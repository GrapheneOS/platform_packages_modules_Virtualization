# Gatekeeper HAL Integration

## Component Overview

The Gatekeeper Hardware Abstraction Layer (HAL) is responsible for verifying
user authentication credentials (like PINs, passwords, or patterns) and managing
enrollment securely.

## Architecture

### VM-Backed Execution (Security VM)

Unlike a traditional TEE approach where a host-side HAL daemon translates binder
calls into TEE-specific IPC messages, the VM-backed Gatekeeper implementation
handles the AIDL interface directly within the Trusty Security VM.

*   **The TA is the HAL:** The Gatekeeper TA (`gatekeeper_with_thal`) depends on
    `frameworks/native/libs/binder/trusty/rust/rpcbinder` and the Gatekeeper
    AIDL interfaces.

*   **RPC Binder Proxies:** The `trusty_security_vm_launcher` parses a
    configuration file (`security_vm_rpc_services.json`) and publishes the
    `android.hardware.gatekeeper.IGatekeeper/default` service to the host
    Android `servicemanager`.

*   **Communication:** When the Android framework needs to interact with
    Gatekeeper, it talks to a proxy object that forwards the RPC binder calls
    directly to the TA running inside the VM.

## VINTF Configuration

The VINTF fragment for Gatekeeper HAL in the security pVM:

*   `android.hardware.gatekeeper-service.security_vm.xml`: The VINTF fragment
    that advertises the VM-backed Gatekeeper AIDL service to the Android
    framework. This fragment is packaged into the APEX.

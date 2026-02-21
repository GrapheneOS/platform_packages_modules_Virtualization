# AuthMgrFE Trusted Application

## Component Overview

**Path:** `trusty/user/app/authmgr/authmgr-fe`

The Authentication Manager Front-End (AuthMgrFE) is a critical Trusted
Application (TA) that runs within the Trusty Security VM. Its primary role is to
authenticate the VM with the TEE backend and facilitate authorized connections
to Trusted HALs via the AuthMgr protocol.

## Core Responsibilities

1.  **hwbcc Server for Protected VMs:** AuthMgrFE acts as the user space owner
    of the VM's DICE chain and associated Compound Device Identifiers (CDIs).
    The DICE handover from `pvmfw` is presented to the Trusty kernel and
    accessed exclusively by this TA. It serves `HWBCC_GET_BCC` and
    `HWBCC_SIGN_DATA` requests, enabling other TAs (like KeyMint) to obtain DICE
    cert chains and perform signing operations.

2.  **AuthMgr Protocol Implementation:** AuthMgrFE serves as the in-VM service
    manager for Trusty TAs requesting AIDL-based Trusted HALs (e.g.,
    `ISecureStorage`, `IHWCryptoKey`), which are typically implemented in the
    TEE. For remote services, AuthMgrFE runs the AuthMgr handshake: it
    authenticates to AuthMgr-BE using the pVM’s DICE-derived identity, requests
    authorization for the specific HAL interface, and on success returns an
    authenticated connection (Binder handle/FD) to the caller. This lets the
    remote TEE verify client identity and authorization; AuthMgrBE enforces
    rollback protection so only non–rolled-back pVM payloads are granted access.

## Authentication and Connection Flow

1.  **Phase 1 (VM Authentication):** On startup, AuthMgrFE uses the pVM's DICE
    handover to authenticate itself to the AuthMgr-BE. This step provides
    rollback protection, ensuring that only authorized OS versions can establish
    connections. The DICE policy constructed by AuthMgrFE guarantees that older,
    potentially compromised VM versions cannot authenticate successfully.
2.  **Phase 2 (Connection Authorization):** When a client TA requests a Trusted
    HAL interface (e.g., `wait_for_interface`), AuthMgrFE's `ITrustyAccessor`
    implementation delegates the connection. It executes Phase 2 of the AuthMgr
    protocol to request an authorized connection from the AuthMgr-BE and returns
    the corresponding File Descriptor (handle) back to the client TA.

## Configuration Options

AuthMgrFE exposes build-time configurations in the Security VM makefiles (e.g.,
`vm-arm64-security.mk`):

*   `AUTHMGRFE_ACCESSOR_DEVICESTATE`: Enables remote access for device state.

*   `AUTHMGRFE_ACCESSOR_STORAGE`: Enables remote access for secure storage.

*   `AUTHMGRFE_ACCESSOR_HWCRYPTO`: Enables remote access for hardware crypto.

Note: In placeholder/mock environments, these are typically set to `false`, and
the VM uses local placeholder implementations instead of routing through
AuthMgrFE for hardware services.

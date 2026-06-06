# Android Security VM Documentation

## Overview

This documentation covers the Android Security VM (Trusty VM), which hosts
security-critical Trusted Applications (TAs) such as KeyMint, Gatekeeper, and
AuthMgrFE within a protected Virtual Machine environment, separate from the
primary Android OS.

## High-Level Architecture

The system is composed of the following key layers:

1.  **Security VM Payload (Trusty OS):**

    *   A lightweight, secure operating system (Trusty) running within a VM.
    *   Hosts Trusted Applications (TAs) like KeyMint, Gatekeeper, and
        AuthMgrFE.
    *   Communicates with the host (Android) via BinderRPC over `virtio-vsock`
        over `virtio-pci` transport
    *   Communicates with the TEE via AuthMgrFE over BinderRPC over
        `virtio-vsock` over `virtio-msg-ffa` transport

2.  **Security VM Launcher (Android System Extension):**

    *   A native daemon (`trusty_security_vm_launcher`) responsible for starting
        and managing the Security VM.
    *   Located in the `system_ext` partition.
    *   Interacts with the `VirtualizationService` to launch the VM payload.

3.  **HAL Integration (KeyMint/Gatekeeper):**

    *   Android HAL services (e.g., `android.hardware.security.keymint`) run in
        the host OS.
    *   They communicate with the TAs inside the VM using `libvmclient` over
        vsock, replacing the traditional direct SMC/HVC calls used in TEE
        implementations.

4.  **Vendor APEX Integration:**

    *   The system supports dynamic selection of security implementations
        (VM-based vs. TEE-based) at boot time.
    *   Vendor APEX packages (`com.android.hardware.keymint`) contain the
        specific HAL binaries and VINTF fragments.
    *   System properties (`ro.boot.vendor.apex.<name>`) determine which APEX is
        mounted, allowing a single system image to support multiple security
        backends.

## Component Interaction Diagram

<!-- TODO: Generate component_diagram.png from component_diagram.mmd using go/mermaid-internal. It is recommended to use the mermaid live editor to save as SVG and convert to PNG to preserve a high quality image (see [svg_to_png](svg_to_png.md)). Also, update the diagram with any missing components or interactions after reading the documentation. -->

![](component_diagram.png)

## Detailed Documentation Topics

Explore the following documents for in-depth information on specific components
and configurations:

### Core Components

*   [Security VM Payload](security_vm_payload.md): Details on the Trusty OS
    image, build process, and installation.
*   [Security VM Launcher](security_vm_launcher.md): Architecture and
    configuration of the host-side launcher service.
*   [AuthMgrFE TA](authmgr_fe.md): Explanation of the Authentication Manager
    Front-End TA that handles VM authentication and DICE chains.
*   [KeyMint HAL Integration](keymint_hal.md): How the KeyMint HAL communicates
    with the VM and TEE backends.
*   [KeyMint Vendor APEX](keymint_apex.md): Explanation of the APEX module used
    for delivering and selecting the KeyMint implementation.
*   [Gatekeeper HAL Integration](gatekeeper_hal.md): How the Gatekeeper HAL
    communicates with the VM and TEE backends.
*   [Gatekeeper Vendor APEX](gatekeeper_apex.md): Explanation of the APEX module
    used for delivering and selecting the Gatekeeper implementation.

### Configuration & Enablement

*   [Soong Variable Analysis](soong_variable_analysis.md): A deep dive into the
    build system variables (`trusty_system_vm`) that control the Security VM
    features.
*   [Device Config](device_config.md): Analysis of the build-time configuration
    necessary to enable the security pVM and its HALs.
*   [Porting Guidle](porting_guide.md): Recommended approach for OEMs to
    bring-up the security pVM on a new device.

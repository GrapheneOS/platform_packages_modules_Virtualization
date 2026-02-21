# Soong Variable Analysis

## 1. trusty_system_vm.enabled

This variable is the master switch for the Security VM feature. Setting it to
`true` in a product makefile (via `$(call soong_config_set_bool,
trusty_system_vm, enabled, true)`) triggers the build and installation of both
the guest OS payload and the host-side launcher service.

### Definition

*   **Variable Domain:** `trusty_system_vm`
*   **Variable Name:** `enabled`
*   **Type:** Boolean

### Usage in Build Files

1.  **`trusty/vendor/google/aosp/scripts/Android.bp`**:

    *   **Controls Payload Build:** The `trusty_security_vm_unsigned` target
        (prebuilt_etc) is conditionally enabled only when
        `trusty_system_vm.enabled` is true for `android` OS on `arm64`/`x86_64`.
    *   **Effect:** Prevents the VM payload (the Trusty OS binary) from being
        installed on devices that don't opt-in.

2.  **`packages/modules/Virtualization/guest/trusty/security_vm/launcher/Android.bp`**:

    *   **Controls Launcher Build:** The `trusty_security_vm_launcher` binary
        (Rust) is conditionally enabled.
    *   **Controls Init Script:** `trusty_security_vm_launcher.rc` is only
        installed if enabled.

## 2. trusty_system_vm.placeholder_trusted_hal

This variable creates a "test/dev" build of the Security VM. Setting it to
`true` in a product makefile (via `$(call soong_config_set_bool,
trusty_system_vm, placeholder_trusted_hal, true)`) adds a local placeholder for
secure storage and a local sofware placeholder for hwcrypto, allowing developers
to test the VM architecture on devices (like Cuttlefish) that lack the specific
TEE remote services for a fully secure implementation.

### Definition

*   **Variable Domain:** `trusty_system_vm`
*   **Variable Name:** `placeholder_trusted_hal`
*   **Type:** Boolean

### Usage in Build Files

1.  **`trusty/vendor/google/aosp/scripts/Android.bp`**:

    *   **Selects Payload Variant:**
        *   If `true`: `PROJECT_NAME=vm-arm64-security-placeholder-trusted-hal`
        *   If `false`: `PROJECT_NAME=vm-arm64-security`
    *   **Effect:** Chooses a different Trusty makefile (`.mk` file). The
        placeholder variant includes software-backed implementations of
        keys/crypto instead of relying on real hardware root-of-trust, suitable
        for emulation or testing when the Trusted HAL or VM2TZ channel is not
        supported.

2.  **`packages/modules/Virtualization/guest/trusty/security_vm/launcher/Android.bp`**:

    *   **Selects Config:**
        *   If `true`: Uses `security_vm_rpc_services_hal_placeholders.json` and
            `security_vm_launcher-arm64.rc.placeholder`.
        *   If `false`: Uses default `security_vm_rpc_services.json`.
    *   **Effect:** Configures the launcher to expose different RPC services or
        use different instance IDs matching the placeholder payload.

3.  **`device/generic/trusty/apex/com.android.hardware.keymint/Android.bp`**:

    *   **Adds VINTF Fragments:**
        *   If `true`: Adds
            `android.hardware.security.hwcrypto.sharedsecret-service.trusty_system_vm_placeholders.xml`.
    *   **Effect:** Advertises the placeholder capabilities to the Android
        framework.

## 3. trusty_vendor_vm.enabled

This variable manages a separate VM instance intended for vendor/OEM specific
trusted applications, distinct from the core system Security VM.

### Definition

*   **Variable Domain:** `trusty_vendor_vm`
*   **Variable Name:** `enabled`
*   **Type:** Boolean

### Usage in Build Files

-   **`trusty/vendor/google/aosp/scripts/Android.bp`**:
    *   **Controls Vendor Payload:** Conditionals the
        `trusty_memshare_vm_unsigned` module.
    *   **Effect:** Enables the build of a secondary, vendor-specific VM (likely
        for "memshare" or other OEM extensions).

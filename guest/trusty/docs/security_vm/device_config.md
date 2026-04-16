# Device Makefile Configuration

OEMs need to enable Security VM components in their device builds. Typically,
this requires changes to the device makefiles for both the **vendor** and
**system** partitions.

An example device configuration demonstrating how to enable and configure the
Security VM is at:

**Path:** `device/generic/trusty/qemu_trusty_base.mk`

## Vendor device.mk

1.  **Define Soong Variables:** In the device's `BoardConfig.mk` or `device.mk`,
    the `trusty_system_vm` namespace must be configured.

    ```makefile
    TRUSTY_SYSTEM_VM := enabled
    $(call soong_config_set_bool, trusty_system_vm, enabled, true)
    $(call soong_config_set, trusty_system_vm, buildtype, $(TARGET_BUILD_VARIANT))
    ```

2.  **Add the Trusted HAL VINTF:**

    ```makefile
    # VINTF for Trusted HAL services, exclusive to pVM
    # these VINTF declare the HAL services as "exclusive-to="virtual-machine"
    # allowing Android Treble compatibility checks to be launched from an AVF test_vm

    PRODUCT_PACKAGES += \
        android.hardware.security.see.storage-service.trusty.xml \
        android.hardware.security.see.authmgr.xml \
        android.hardware.security.see.devicestate-service.trusty.xml \
    ```

3.  **Add the necessary APEXes:**

    Ensure below APEX are included in the build, with both the TEE and pVM
    variants:

    *   `com.android.hardware.keymint`
    *   `com.android.hardware.gatekeeper`
    *   `com.android.hardware.security.see.hwcrypto`

    see example for these APEX at `device/generic/trusty/apex`

    and example on how to integrate them in the vendor device.mk

    ```makefile
    $(call inherit-product, device/generic/trusty/apex/com.android.hardware.gatekeeper/trusty-apex.mk)
    $(call inherit-product, device/generic/trusty/apex/com.android.hardware.keymint/trusty-apex.mk)
    $(call inherit-product, device/generic/trusty/apex/com.android.hardware.security.see.hwcrypto/trusty-hwcryptohal-apex.mk)
    ```

4.  **select default vendor APEX**

    The vendor device.mk ought to select the default for its vendor APEXes. Here
    is an example to select the vendor apexes for the security_vm:

    ```makefile
    PRODUCT_SYSTEM_DEFAULT_PROPERTIES += \
        ro.boot.vendor.apex.com.android.hardware.keymint=com.android.hardware.keymint.trusty_system_vm \
        ro.boot.vendor.apex.com.android.hardware.security.see.hwcrypto=com.android.hardware.security.see.hwcrypto.trusty_tee.shared_secret \
        ro.boot.vendor.apex.com.android.hardware.gatekeeper=com.android.hardware.gatekeeper.trusty_security_vm \

    ```

## System device.mk

1.  **Define Soong Variables:** In the device's `BoardConfig.mk` or `device.mk`,
    the `trusty_system_vm` namespace must be configured.

    ```makefile
    $(call soong_config_set_bool, trusty_system_vm, enabled, true)
    $(call soong_config_set, trusty_system_vm, buildtype, $(TARGET_BUILD_VARIANT))
    ```

    For early integration phase, enabling placeholder trusted hals, local to the
    pVM, instead of the final remote TEE services, is recommended.

    In this phase, the system device makefile shall include:

    ```makefile
    TRUSTY_SYSTEM_VM := enabled_wenabled_with_placeholder_trusted_hal
    $(call soong_config_set_bool, trusty_system_vm, enabled, true)
    $(call soong_config_set, trusty_system_vm, buildtype, $(TARGET_BUILD_VARIANT))

    # enable placeholder trusted hals (local into the security_vm)
    $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, true)

    # enable Keymint non-secure features for early integration purpose
    # 1. provisioning via hal is not safe but is a good first step
    # (to be replaced by secure storage trusted hal, reading from the persistent
    # file system, after the provisioning tool provisioned the attestation ids
    # in factory)
    $(call soong_config_set_bool, trusty_system_vm, keymint_reprovisioning_via_hal, true)

    # 2. keymint rot populated via hal is not safe but is a good first step
    # (to be replaced by RoT being populated via GBL in the pvmfw ref dt)
    $(call soong_config_set_bool, trusty_system_vm, keymint_rot_nonsecure, true)
    ```

2.  **Add Security pVM artifacts:**

    *   Include the Security VM product definition to pull in the launcher and
        payload packages.

    ```makefile

    $(call
    inherit-product,
    packages/modules/Virtualization/guest/trusty/security_vm/security_vm.mk)

    # add the Keymint HAL (system_ext service interacting with security-vm)
    PRODUCT_PACKAGES += \
        android.hardware.security.keymint-service.trusty_system_vm \

    # note: gatekeeper HAL service is directly served by the security_vm and
    # does not require another service

    ```

3.  configure the device sepolicy

    Add into the device makefile:

    ```
    SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS += device/<my-device>/sepolicy/system_ext/private
    ```

# Device sepolicy Configuration

To run the security VM, its launcher and associated HALs, the device shall
explicitely include in its `SYSTEM_EXT_PRIVATE_SEPOLICY_DIRS` the necessary
sepolicies.

A reference implementation of these policies can be found in
`device/generic/trusty/sepolicy/system_ext/private/`.

Below files shall be added the to the system_ext private sepolicy:

1.  `trusty_security_vm_launcher.te` (New File)

    *   Purpose: Defines the core SELinux domain (trusty_security_vm_launcher)
        and permissions for the new launcher init daemon. It allows the daemon
        to start, use early_virtmgr file descriptors/vsockets, and register its
        various Binder RPC accessor services (KeyMint, Gatekeeper, Widevine, HW
        crypto) with the service manager.

    1.  `gatekeeperd.te`

        *   Purpose: Updates the Gatekeeper daemon's policy, granting it
            permission to call the trusty_security_vm_launcher via Binder and
            find the accessor_trusty_gatekeeper_service. It also allows
            gatekeeperd to use early virtmgr file descriptors and vsockets.

    2.  `hal_keymint_system.te`

        *   Purpose: Updates the system KeyMint HAL policy to allow it to
            communicate with the launcher via Binder. It also ensures it can
            retrieve device properties (like serial number and security patch
            level) needed for its operations.

    3.  `keystore.te`

        *   Purpose: Updates the Keystore daemon's policy, allowing it to
            perform Binder calls to the trusty_security_vm_launcher.
            Specifically, it grants Keystore permission to find and use the
            accessor_trusty_hwcrypto_sharedsecret_service over vsock.

    4.  `service.te`

        *   Purpose: Registers the newly introduced Binder RPC accessor services
            (e.g., accessor_trusty_keymint_comm_service,
            accessor_trusty_gatekeeper_service, etc.) as recognized SELinux
            service types so they can be managed by servicemanager.

    5.  `file_contexts`

        *   Purpose: Maps the physical file path of the launcher executable
            (/system_ext/bin/trusty_security_vm_launcher or
            /system/system_ext/bin/trusty_security_vm_launcher) to its
            corresponding SELinux context (trusty_security_vm_launcher_exec) so
            it transitions to the correct domain when executed by init.

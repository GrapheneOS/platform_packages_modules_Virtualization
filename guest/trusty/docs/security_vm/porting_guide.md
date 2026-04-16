# Security pVM Porting Guide

This guides describes the process for porting security VM to new devices.

## 1. Prerequisites

### 1.1. FBE via linux driver

In a pVM, Keymint TA no longer handles File-Based Encryption (FBE);
`convertStorageKeyToEphemeral` is not supported. Devices should use the Linux
ioctls `BLKCRYPTOPREPAREKEY` and `BLKCRYPTOGENERATEKEY` (available since kernel
6.16) for the FBE flow. For more background, see linux kernel's
[inline encryption](https://docs.kernel.org/block/inline-encryption.html#kernel-support)
documentation.

If the device kernel does not yet support this FBE protocol, you can proceed by
temporarily disabling FBE:

```makefile
TARGET_RECOVERY_FSTAB_GENRULE := gen_fstab.<device-name>-no-encrypt
```

### 1.2. Secretkeeper lazily loaded

Secretkeeper will be connected to by the virtmgr at early boot.

Make sure that the secretkeeper vendor service supports lazy loading, by adding
the interface declaration in its `.rc` file, as shown below.

```
service vendor.secretkeeper.trusty /vendor/bin/hw/android.hardware.security.secretkeeper.trusty
    class hal
    user nobody
    group drmrpc
    interface aidl android.hardware.security.secretkeeper.ISecretkeeper/default
```

## 2. Recommended bring-up phases

To simplify integration, enable features progressively:

*   [2.1](#21-placeholder-trusted-hals): Start by adding only AVF-specific
    components without enforcing the full security posture, using local
    placeholder Trusted HALs (Secure Storage and HWCrypto).

*   [2.2](#22-tee-remote-trusted-hals): Next, enable the remote TEE Trusted
    HALs, once VM2TZ and the TEE services are available.

*   [2.3](#23-gbl-rot-support): Then, enable RKP and Keymint Attestation when
    the device supports a global RoT (GBL RoT) feature.

*   [2.4](#24-keymint-provisioning): Finally, run the keymint provisioning tool.

### 2.1. Placeholder Trusted HALs

This phase allows:

*   security pVM booting
*   Device Lock/Unlock functional
*   IKeymintDevice and ISharedSecret VTS tests passing

Limitations:

*   RKP and Key attestation disabled
*   User Pin/Pattern/Password not retained through reboot
*   Strongbox disabled (Shared HMAC Secret is only local to the pVM)

Temporary CLs:

*   disable strongbox (until ISharedSecret can be served by HWCrypto Trusted HAL
    in the TEE)

*   the virtmgr feature RELEASE_AVF_FORWARD_ROOT_OF_TRUST_PROPS_TO_SECURITY_VM
    should also be disabled until the OEM integrates with A17 GBL, making sure
    this CL is available:

    *   [libgbl: Write AVB information to reference DT](https://android.googlesource.com/platform/bootable/libbootloader/+/764da019dcf5d4de0235036202eef8ba2846f369)
    *   apply
        [pa/3895280](https://partner-android-review.googlesource.com/3895280) to
        disable virtmgr's RELEASE_AVF_FORWARD_ROOT_OF_TRUST_PROPS_TO_SECURITY_VM
        feature

*   Enable the in-memory mock secure storage for Keymint and Gatekeeper

    *   apply
        [pa/3900883](https://partner-android-review.googlesource.com/3900883)
    *   Note: if your keystone timestamp is older than 2026/04/14, then also
        add:
        [patching-keymint-and-gatekeeper](#a11-patching-keymint-and-gatekeeper-tas-for-in-memory-mock-storage)

System Device Makefile changes:

*   make sure that in both system and vendor makefile, the
    `placeholder_trusted_hal` option is enabled.

    *   See Detailed Instructions at
        [System Device.mk](./device_config.md#system-devicemk).

    ```makefile
    $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, true)

    $(call soong_config_set_bool, trusty_system_vm, keymint_rot_nonsecure, true)

    $(call soong_config_set_bool, trusty_system_vm, keymint_reprovisioning_via_hal, true)
    ```

### 2.2. TEE Remote Trusted HALs

This phase allows:

*   Security pVM booting
*   Device Lock/Unlock fully functional through reboots
*   Strongbox enabled (Shared HMAC Secret is now served by TEE and shared with
    Secure Element)

*   Following VTS tests passing:

    *   VtsAidlSharedSecretTargetTest
    *   VtsHalGatekeeperTargetTest
    *   VtsAidlSecureClockTargetTest
    *   VtsAidlKeyMintTargetTest

Limitations:

*   RKP disabled

System Device Makefile changes:

*   disable the `placeholder_trusted_hal` option in system device makefile, keep
    keymint_reprovisioning_via_hal and keymint_rot_nonsecure to true

    ```makefile
    $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, false)

    $(call soong_config_set_bool, trusty_system_vm, keymint_rot_nonsecure, true)

    $(call soong_config_set_bool, trusty_system_vm, keymint_reprovisioning_via_hal, true)
    ```

Revert previous temporary CLs:

*   revert disable strongbox
*   revert the mock secure storage
    [pa/3900883](https://partner-android-review.googlesource.com/3900883)

Temporary CLs:

*   keep [pa/3895280](https://partner-android-review.googlesource.com/3895280)
    to disable virtmgr's RELEASE_AVF_FORWARD_ROOT_OF_TRUST_PROPS_TO_SECURITY_VM
    feature

### 2.3. GBL RoT support

This phase allows:

*   Security pVM booting
*   Device Lock/Unlock fully functional through reboots
*   Strongbox enabled (Shared HMAC Secret is now served by TEE and shared with
    Secure Element)

*   Following VTS tests passing:

    *   VtsAidlSharedSecretTargetTest
    *   VtsHalGatekeeperTargetTest
    *   VtsAidlSecureClockTargetTest
    *   VtsAidlKeyMintTargetTest

*   RKP tests enabled:

    *   VtsHalRemotelyProvisionedComponentTargetTest
    *   adb shell cmd remote_provisioning certify default

System Device Makefile changes:

*   disable the `placeholder_trusted_hal` and `keymint_rot_nonsecure` options in
    system device makefile, keep keymint_reprovisioning_via_hal to true

    ```makefile
    $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, false)

    $(call soong_config_set_bool, trusty_system_vm, keymint_rot_nonsecure, false)

    $(call soong_config_set_bool, trusty_system_vm, keymint_reprovisioning_via_hal, true)

    ```

    Revert previous temporary CLs:

*   enable RELEASE_AVF_FORWARD_ROOT_OF_TRUST_PROPS_TO_SECURITY_VM by reverting
    [pa/3895280](https://partner-android-review.googlesource.com/3895280)

### 2.4. Keymint Provisioning

See the Keymint Provisioning Tool User's Guide at
`trusty/keymint/provisioning/README.md`.

This phase allows:

*   Security pVM booting
*   Device Lock/Unlock fully functional through reboots
*   IKeymintDevice and ISharedSecret VTS tests passing
*   Strongbox enabled (Shared HMAC Secret is now served by TEE and shared with
    Secure Element)

*   Following VTS tests passing:

    *   VtsAidlSharedSecretTargetTest
    *   VtsHalGatekeeperTargetTest
    *   VtsAidlSecureClockTargetTest
    *   VtsAidlKeyMintTargetTest

*   RKP tests enabled

    *   VtsHalRemotelyProvisionedComponentTargetTest
    *   `adb shell cmd remote_provisioning certify default`

System Device Makefile changes:

*   disable the `placeholder_trusted_hal`, `keymint_rot_nonsecure` and
    `keymint_reprovisioning_via_hal` options in system device makefile:

    ```makefile
    $(call soong_config_set_bool, trusty_system_vm, placeholder_trusted_hal, false)

    $(call soong_config_set_bool, trusty_system_vm, keymint_rot_nonsecure, false)

    $(call soong_config_set_bool, trusty_system_vm, keymint_reprovisioning_via_hal, false)

    ```

## Annex

### A.1. integrate a PDK change in keystone

it might occur that a partner's keystone branch requires some patches available
in the PDK but not yet merged in keystone.

In order to easily cherry-pick these patches, the recommended approach is shown
below with an example using two changes in keymint and gatekeeper trusty
repositories.

#### A.1.1 patching Keymint and Gatekeeper TAs for in-memory mock storage

This is necessary if the keystone workspace is older than 2026/04/14

```
$ pushd trusty/user/app/keymint
$ git remote add pdk https://partner-android.googlesource.com/trusty/app/keymint
$ git fetch pdk trunk-widevine_oemcrypto-fs-release
$ git log --oneline pdk/trunk-widevine_oemcrypto-fs-release
$ git cherry-pick ec57f35
$ popd

$ pushd trusty/user/app/gatekeeper
$ git remote add pdk https://partner-android.googlesource.com/trusty/app/gatekeeper
$ git fetch pdk trunk-widevine_oemcrypto-fs-release
$ git log --oneline pdk/trunk-widevine_oemcrypto-fs-release
$ git cherry-pick 87ee6b4
$ popd
```

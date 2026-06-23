# test_vm

The Trusty test_vm payload includes multiple tests:

1.  **raw vsock unit tests**
2.  **Trusted HAL VTS tests**
3.  **Trusted HAL vintf test**

## 1. raw vsock unit tests

the "raw vsock" test TA, allowing to test the VM to Trustzone IPC; integration
for virtio-vsock over virtio msg over FFA, across the pVM, the hypervisor, the
EL3 firmware, optionally the SEL2 hypervisor and finally the Secure World TEE.

The raw vsock test TA is a Trusty test TA which source is located at
`trusty/user/base/lib/tipc/tipc_srv.c`. This test TA in the test_vm, expects the
existence of a service in the TEE exposed on port 0, and implementing a simple
service logic (echo for example).

A TEE vendor, working on supporting the device side of the vsock connection, is
welcome to rely on the "raw vsock" test TA for early testing. For this test to
be leveraged, the TEE vendor will need to integrate a service able to interact
with this test TA client. The easiest way to do so is to mimic to Trusty
implementation for this service at `trusty/user/base/lib/tipc/test/main/main.c`.

-   **test artifacts**:

    The test_vm artifacts are defined by [./Android.bp](./Android.bp)

    These artifacts can be built with one of the below commands:

    -   `m VirtioVsockOverVirtioMsgFFATargetTest`

    The above command builds the test_vm artifacts and package them into a
    standalone **atest** (Android Automatest Test) package, built at ``.

-   **automated testing instructions**:

    The test package automated execution requires atest to be available:

    -   `atest VirtioVsockOverVirtioMsgFFATargetTest`

    when atest is not available, see
    [Annex: manual testing instructions](#annex-manual-testing-instructions)

## 2. Trusted HAL VTS tests

the test_vm also includes one test TA, each implementing the VTS for one of the
standard interface that a pVM client can use to interact with a remote TEE
service. These standardised interfaces, called trusted HALs, are described at
`hardware/interfaces/security/see`. The test_vm includes:

-   AuthMgr test TA (source code located at
    `trusty/user/app/authmgr/authmgr-be/lib`)
-   Secure Storage test TA (source code located at
    `trusty/user/app/storage/test/storage-unittest-aidl/vts`)
-   HWCrypto test TA (source code located at
    `trusty/user/app/sample/hwcryptokey-test`)
-   Device State test TA (source code located at
    `trusty/user/app/sample/devicestate-test`)

-   **test artifacts**:

    The test_vm artifacts are defined by [./Android.bp](./Android.bp)

    These artifacts can be built with one of the below commands:

    -   `m VtsSeeHalTargetTest`

    The above command builds the test_vm artifacts and package them into a
    standalone **atest** (Android Automatest Test) package, built at ``.

-   **automated testing instructions**:

    The test package automated execution requires atest to be available:

    -   `atest VtsSeeHalTargetTest`

    when atest is not available, see
    [Annex: manual testing instructions](#annex-manual-testing-instructions)

## 3. Trusted HAL VINTF tests

The test_vm also includes the VINTF test TA which allows to check the vendor
support of the Trusted HALs (version and API hash), against the expected
compatibility matrix for a given Android Dessert Release.

The vintf test TA source code is located at `trusty/user/app/sample/vintf/app`.
this test also require an Android cc_test called
`vts_treble_vintf_trusted_hal_test`, defined at
`test/vts-testcase/hal/treble/vintf/Android.bp`.

-   **test artifacts**:

    The test_vm artifacts are defined by
    `test/vts-testcase/hal/treble/vintf/Android.bp`

    These artifacts can be built with one of the below commands:

    -   `m vts_treble_vintf_trusted_hal_test`

    The above command builds the test_vm artifacts and package them into a
    standalone **atest** (Android Automatest Test) package, built at ``.

-   **automated testing instructions**:

    The test package automated execution requires atest to be available:

    -   `atest vts_treble_vintf_trusted_hal_test`

    when atest is not available, see
    [Annex A1: manual testing instructions](#annex-a1-manual-testing-instructions)

## Annex A1: manual testing instructions

When atest is not available, the manual testing instructions can be derived by
reviewing the Android Test configuration file:

-   for raw vsock test: [AndroidTest.vsock.xml](./AndroidTest.vsock.xml) or :
-   for trusted hal VTS tests: [AndroidTest.vts.xml](./AndroidTest.vts.xml)
-   for trusted hal vintf tests:
    `test/vts-testcase/hal/treble/vintf/vts_treble_vintf_trusted_hal_test.xml`

1.  the device shall be rooted with `adb root` (as specified by the
    **RootTargetPreparer** xml section)

2.  the **test_vm artifacts** shall be pushed to the device at
    `/data/local/tmp/trusty_test_vm` (as specified by the **PushFilePreparer**
    xml section)

    -   `trusty-ut-ctrl.system`
    -   `trusty-ut-ctrl.sh`
    -   `trusty-vm-launcher.sh`
    -   `trusty-vm-kill.sh`
    -   `trusty-wait-ready.sh`
    -   `trusty-test_vm-config.json`
    -   `trusty_test_vm_instance_id`
    -   `trusty_test_vm.elf`

3.  **test preparation phase**: (as specified by the
    **RunCommandTargetPreparer** xml section, and the *run-bg-command* and
    *run-command*)

    -   in one adb shell terminal:

    `sh /data/local/tmp/trusty_test_vm/trusty-vm-launcher.sh` (background)

    -   in a second adb shell terminal:

    `sh /data/local/tmp/trusty_test_vm/trusty-wait-ready.sh`

    when the trusty-wait-ready script completes successfully, proceed to the
    console capture phase.

4.  **test_vm console capture**: The test_vm console can be retrieved from
    another adb terminal: `adb shell tail -f
    /data/local/tmp/trusty_test_vm/logs/test_vm_console.log |tee
    test_vm_console.log`. This log can be consulted while the tests are running.

5.  **test execution phase**: (as specified by the **ExecutableTargetTest** xml
    section, and the *test-command-line* entries)

    -   please look into the Android Test Configuration file and derive from the
        *test-command-line* entries, the list of commands invoked for that
        particular test package.

    -   for example, the raw vsock test configuration
        [AndroidTest.vsock.xml](./AndroidTest.vsock.xml), defines one entry for
        the *test-command-line*:

        -   `/data/local/tmp/trusty_test_vm/trusty-ut-ctrl.sh
            com.android.ipc-unittest.ctrl`

6.  **test clean-up phase**: (as specified by the **RunCommandTargetPreparer**
    xml section, and the *teardown-command*)

    -   `sh /data/local/tmp/trusty_test_vm/trusty-vm-kill.sh`

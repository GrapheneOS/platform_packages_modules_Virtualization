## Overview
This project is AVF, delivered as an APEX module, named com.android.virt .
It depends on crosvm, and provides virtual machine as a service to other processes running on android.

## Test Changes
After modifying crosvm or any code in this project, follow this procedure to test

1. **Build and Install the Virt APEX**:
   Run the helper script to build the APEX and install it to your connected device via adb.
   ```bash
   ./scripts/build_and_install_microdroid.sh
   ```

2. **Boot and Test Microdroid**:
   Run the expect script to start Microdroid and verify that it boots successfully. This script expects to be run from the root of the AOSP tree.
   ```bash
   ./scripts/test_microdroid.exp
   ```

   To test a protected VM, pass the `--protected` flag as an argument:
   ```bash
   ./scripts/test_microdroid.exp --protected
   ```

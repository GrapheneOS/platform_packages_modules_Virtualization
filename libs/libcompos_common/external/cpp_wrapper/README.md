# C++ Wrapper for Verified Dex2oat API

This directory contains a C++ wrapper around the C FFI of `libcom_android_compos_ffi_c`.
It is used by ART to interact with the Compilation OS (ComPOS) service.

## Structure

*   `include/`: Public headers for the wrapper.
*   `src/`: Implementation files.
    *   `verified_dex2oat_api.cc`: Dynamically loads `libcom_android_compos_ffi_c.so` and resolves symbols.
    *   `verified_dex2oat.symbols`: List of symbols to be loaded from `libcom_android_compos_ffi_c.so`.
*   `tools/`: Tools for maintaining the wrapper.
    *   `generate_exported_symbols.py`: Helper script to regenerate `verified_dex2oat.symbols`.

## How it works

The wrapper dynamically loads `libcom_android_compos_ffi_c.so` using `dlopen` and resolves the symbols listed in `src/verified_dex2oat.symbols` using `dlsym`.

## Updating exported symbols

If the C API defined in `libs/libcompos_common/external/include/verified_dex2oat/verified_dex2oat_compilation.h` changes, the `verified_dex2oat.symbols` file must be updated.

You can use the `generate_exported_symbols.py` script to regenerate it.

### How to run `generate_exported_symbols.py`

1.  Initialize your Android build environment from the AOSP root:
    ```bash
    source build/envsetup.sh
    lunch <target>
    ```
    (This is required because the script uses `header-abi-dumper` from prebuilts, which requires `ANDROID_BUILD_TOP` to be set).

2.  Run the script from the AOSP root:
    ```bash
    python3 packages/modules/Virtualization/libs/libcompos_common/external/cpp_wrapper/tools/generate_exported_symbols.py \
      packages/modules/Virtualization/libs/libcompos_common/external/include/verified_dex2oat/verified_dex2oat_compilation.h \
      packages/modules/Virtualization/libs/libcompos_common/external/cpp_wrapper/src/verified_dex2oat.symbols
    ```

3.  Verify the changes in `verified_dex2oat.symbols` (e.g., using `git diff`).

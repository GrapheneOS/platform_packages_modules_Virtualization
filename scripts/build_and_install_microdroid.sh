#!/bin/bash

set -e

# Ensure the build environment is initialized
if [ -z "$ANDROID_PRODUCT_OUT" ]; then
    echo "ERROR: ANDROID_PRODUCT_OUT is not set."
    echo "Please run 'source build/envsetup.sh' and 'lunch' before running this script."
    exit 1
fi

# Detect which APEX is installed on the device
if adb shell [ -f /system/apex/com.google.android.virt.apex ] 2>/dev/null; then
    APEX_NAME="com.google.android.virt"
else
    APEX_NAME="com.android.virt"
fi

echo "========================================"
echo "1. Building $APEX_NAME APEX"
echo "========================================"
m $APEX_NAME

APEX_PATH="$ANDROID_PRODUCT_OUT/system/apex/$APEX_NAME.apex"

if [ ! -f "$APEX_PATH" ]; then
    echo "ERROR: APEX file was not found at $APEX_PATH after build."
    exit 1
fi

echo ""
echo "========================================"
echo "2. Installing APEX to connected device"
echo "========================================"
adb install --force-non-staged "$APEX_PATH"

echo ""
echo "[SUCCESS] Microdroid APEX built and installed successfully."

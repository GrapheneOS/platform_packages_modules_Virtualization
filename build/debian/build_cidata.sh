#!/bin/bash

set -ex

SCRIPT_DIR="$(cd -P -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
TOP="${SCRIPT_DIR}/../../../../../"

OUT_DIR="${OUT_DIR:-out_cidata}"
DIST_DIR="${DIST_DIR:-${OUT_DIR}/dist}"

pushd $TOP

# This is to required to build linux_musl_x86_64
export USE_HOST_MUSL=true

# Turn on optimization as build server is doing
export CLANG_DEFAULT_DEBUG_LEVEL=debug_level_1

# Some notes:
#   - TARGET_PRODUCT must specify one with HOST_CROSS_OS := linux_musl
#   - target 'dist' is required to enable dist mode.
OUT_DIR="${OUT_DIR}" DIST_DIR="${DIST_DIR}" \
build/soong/soong_ui.bash --make-mode TARGET_PRODUCT=cf_arm64_only_phone TARGET_RELEASE=trunk_staging TARGET_BUILD_VARIANT=userdebug \
	ferrochrome_dist dist

popd

echo "Done. check ${DIST_DIR}/cidata.iso and ${DIST_DIR}/cidata_x86_64.iso"

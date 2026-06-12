# python3
# Copyright (C) 2026 The Android Open Source Project
#
# Licensed under the Apache License, Version 2.0 (the "License");
# you may not use this file except in compliance with the License.
# You may obtain a copy of the License at
#
#      http://www.apache.org/licenses/LICENSE-2.0
#
# Unless required by applicable law or agreed to in writing, software
# distributed under the License is distributed on an "AS IS" BASIS,
# WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
# See the License for the specific language governing permissions and
# limitations under the License.

import json
import os
import subprocess
import sys


def run_header_abi_dumper(header, include_paths=None):
    root_dir = os.environ.get("ANDROID_BUILD_TOP")
    if not root_dir:
        raise RuntimeError(
            "ANDROID_BUILD_TOP is not set. Please run lunch from the AOSP root."
        )

    if include_paths is None:
        include_paths = []

    dumper_path = "prebuilts/clang-tools/linux-x86/bin/header-abi-dumper"
    cmd = [
        os.path.join(root_dir, dumper_path),
        "-o",
        "/dev/stdout",
        "-dump-function-declarations",
        header,
        "--",
        "-isystem",
        os.path.join(root_dir, "bionic/libc/include"),
    ]
    for include_dir in include_paths:
        cmd.extend(["-I", include_dir])
    cmd.extend(["-x", "c++-header"])
    result = subprocess.run(cmd, capture_output=True, text=True, check=True)
    if result.returncode != 0:
        raise RuntimeError(f"header-abi-dumper failed {result.stderr}")
    return json.loads(result.stdout)


def parse_sdump_data(json_data, output_path):
    # Build type map
    type_map = {}
    type_lists = [
        "array_types",
        "builtin_types",
        "enum_types",
        "function_types",
        "lvalue_reference_types",
        "pointer_types",
        "qualified_types",
        "record_types",
        "rvalue_reference_types",
    ]

    for list_name in type_lists:
        for item in json_data.get(list_name, []):
            if "linker_set_key" in item and "name" in item:
                type_map[item["linker_set_key"]] = item["name"]

    # Parse functions
    functions = json_data.get("functions", [])
    output_lines = []

    for func in functions:
        name = func.get("function_name")
        ret_type_key = func.get("return_type")
        ret_type = type_map.get(ret_type_key, ret_type_key)

        args = []
        for param in func.get("parameters", []):
            arg_type_key = param.get("referenced_type")
            arg_type = type_map.get(arg_type_key, arg_type_key)
            args.append(arg_type)

        args_str = ",".join(args)
        line = f"SYMBOL({ret_type},{name},({args_str}))"
        output_lines.append(line)

    with open(output_path, "w", encoding="utf-8") as f:
        for line in output_lines:
            f.write(line + "\n")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        usage = (
            "Usage: python3 generate_exported_symbols.py input.h "
            "output.symbols [include_dir1 ... include_dirN]"
        )
        print(usage)
        sys.exit(1)

    input_header = sys.argv[1]
    output_symbols = sys.argv[2]
    extra_includes = sys.argv[3:]
    data = run_header_abi_dumper(input_header, extra_includes)
    parse_sdump_data(data, output_symbols)

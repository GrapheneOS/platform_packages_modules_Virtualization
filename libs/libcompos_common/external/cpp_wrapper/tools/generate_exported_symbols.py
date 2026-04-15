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


def run_header_abi_dumper(header_file, include_dirs=None):
    root_dir = os.environ.get("ANDROID_BUILD_TOP")
    if not root_dir:
        raise RuntimeError(
            "ANDROID_BUILD_TOP is not set. Please run lunch from the AOSP root."
        )

    dumper_path = os.path.join(
        root_dir, "prebuilts/clang-tools/linux-x86/bin/header-abi-dumper"
    )
    if not os.path.exists(dumper_path):
        print(
            f"ERROR: Cannot find header-abi-dumper at {dumper_path}. This"
            " script is only runnable on a linux-x86 host.",
            file=sys.stderr,
        )
        sys.exit(1)

    cmd = [
        dumper_path,
        "-o",
        "/dev/stdout",
        "-dump-function-declarations",
        header_file,
        "--",
        "-isystem",
        os.path.join(root_dir, "bionic/libc/include"),
    ]
    for include_dir in include_dirs:
        cmd.extend(["-I", include_dir])
    cmd.extend(["-x", "c++-header"])
    result = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"header-abi-dumper failed {result.stderr}")
    return json.loads(result.stdout)


def parse_sdump_data(data, output_path):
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
        for item in data.get(list_name, []):
            if "linker_set_key" in item and "name" in item:
                type_map[item["linker_set_key"]] = item["name"]

    # Parse functions
    functions = data.get("functions", [])
    output_lines = []

    for func in functions:
        name = func.get("function_name")
        ret_type_key = func.get("return_type")
        if ret_type_key not in type_map:
            raise RuntimeError(
                f"Failed to resolve return type for function '{name}'. Type ID"
                f" '{ret_type_key}' was not found in the ABI dumper type map."
            )
        ret_type = type_map[ret_type_key]

        args = []
        for param in func.get("parameters", []):
            arg_type_key = param.get("referenced_type")
            if arg_type_key not in type_map:
                raise RuntimeError(
                    "Failed to resolve argument type for parameter in function"
                    f" '{name}'. Type ID '{arg_type_key}' was not found in the"
                    " ABI dumper type map."
                )
            arg_type = type_map[arg_type_key]
            args.append(arg_type)

        args_str = ",".join(args)
        line = f"SYMBOL({ret_type},{name},({args_str}))"
        output_lines.append(line)

    with open(output_path, "w", encoding="utf-8") as f:
        for line in output_lines:
            f.write(line + "\n")


if __name__ == "__main__":
    if len(sys.argv) < 3:
        print(
            "Usage: python3 generate_exported_symbols.py input.h output.symbols"
            " [include_dir1 ... include_dirN]"
        )
        sys.exit(1)

    header_file_arg = sys.argv[1]
    output_file_arg = sys.argv[2]
    include_dirs_arg = sys.argv[3:]
    result_data = run_header_abi_dumper(header_file_arg, include_dirs_arg)
    parse_sdump_data(result_data, output_file_arg)

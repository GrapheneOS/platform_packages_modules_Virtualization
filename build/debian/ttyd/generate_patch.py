#!/usr/bin/env python3
#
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
#

"""Generates xtermjs_url_links.patch from xtermjs_url_links.js for ttyd.

Bug: b/538156799

NOTE: This script compiles the human-readable xtermjs_url_links.js source file
into the single-hunk xtermjs_url_links.patch file applied to ttyd's src/html.h.

To optimize builds and avoid unnecessary patch recomputation, this script
embeds a header comment (`# SOURCE_SHA256: <sha256>`) of xtermjs_url_links.js at
the top of xtermjs_url_links.patch. During builds, cross-build.sh compares the
SHA-256 of xtermjs_url_links.js against this embedded hash and skips running
generate_patch.py unless xtermjs_url_links.js has been modified.
"""

import gzip
import hashlib
import io
import os
import re
import subprocess
import sys

DIFF_MAX_CONTEXT_LINES = "200000"

SCRIPT_DIR = os.path.dirname(os.path.realpath(__file__))
JS_FILE = os.path.join(SCRIPT_DIR, "xtermjs_url_links.js")
PATCH_FILE = os.path.join(SCRIPT_DIR, "xtermjs_url_links.patch")

TTYD_DIR = os.environ.get("TTYD_DIR", "")
if not TTYD_DIR or not os.path.exists(TTYD_DIR):
    if os.path.exists("src/html.h"):
        TTYD_DIR = os.getcwd()

ORIGINAL_HTML_H = os.path.join(TTYD_DIR, "src/html.h")

if not os.path.exists(JS_FILE):
    print(f"Error: {JS_FILE} not found!", file=sys.stderr)
    sys.exit(1)

with open(JS_FILE, "r", encoding="utf-8") as f:
    js_code = f.read()

if not os.path.exists(ORIGINAL_HTML_H):
    print(f"Error: {ORIGINAL_HTML_H} not found!", file=sys.stderr)
    sys.exit(1)

with open(ORIGINAL_HTML_H, "r", encoding="utf-8") as f:
    html_h_content = f.read()

# Extract hex array specifically inside index_html array definition
array_pattern = r'unsigned char index_html\[\]\s*=\s*\{([^}]+)\};'
array_match = re.search(array_pattern, html_h_content, re.DOTALL)
if not array_match:
    print(
        "Error: Could not locate index_html array in src/html.h",
        file=sys.stderr,
    )
    sys.exit(1)

hex_matches = re.findall(r'0x[0-9a-fA-F]{2}', array_match.group(1))
if not hex_matches:
    print(
        "Error: Could not extract hex bytes from index_html array",
        file=sys.stderr,
    )
    sys.exit(1)

byte_data = bytes([int(h, 16) for h in hex_matches])

try:
    with gzip.GzipFile(fileobj=io.BytesIO(byte_data), mode='rb') as gz:
        text = gz.read().decode('utf-8', errors='ignore')
except (OSError, EOFError) as e:
    print(f"Error decompressing src/html.h: {e}", file=sys.stderr)
    sys.exit(1)

old_load = 't.loadAddon(new l.WebLinksAddon)'
new_load = (
    js_code
    + ';t.registerLinkProvider(new window.MultiLineUrlLinkProvider(t));'
    + 't.loadAddon(new l.WebLinksAddon)'
)

if old_load not in text:
    print(
        f"Error: Target injection string '{old_load}' not found in src/html.h!",
        file=sys.stderr,
    )
    sys.exit(1)

if 'MultiLineUrlLinkProvider' not in text:
    text = text.replace(old_load, new_load)

final_size = len(text.encode('utf-8'))

buf = io.BytesIO()
with gzip.GzipFile(fileobj=buf, mode='wb', mtime=0) as gz:
    gz.write(text.encode('utf-8'))
gzipped_data = buf.getvalue()
compressed_len = len(gzipped_data)

lines = ['unsigned char index_html[] = {']
row = []
for b in gzipped_data:
    row.append(f'0x{b:02x}')
    if len(row) == 12:
        lines.append('  ' + ', '.join(row) + ',')
        row = []
if row:
    lines.append('  ' + ', '.join(row))
lines.append('};')
lines.append(f'unsigned int index_html_len = {compressed_len};')
lines.append(f'unsigned int index_html_size = {final_size};')

c_array_str = '\n'.join(lines) + '\n'

new_html_h = os.path.join(SCRIPT_DIR, "new_html.h")
with open(new_html_h, "w", encoding="utf-8") as out:
    out.write(c_array_str)

diff_cmd = ['diff', '-U', DIFF_MAX_CONTEXT_LINES, ORIGINAL_HTML_H, new_html_h]
res = subprocess.run(diff_cmd, capture_output=True, text=True, check=False)
diff_output = res.stdout
diff_lines = diff_output.splitlines(keepends=True)
if diff_lines:
    sha256_hash = hashlib.sha256(js_code.encode('utf-8')).hexdigest()
    source_sha_comment = f'# SOURCE_SHA256: {sha256_hash}\n'
    diff_lines[0] = '--- a/src/html.h\n'
    diff_lines[1] = '+++ b/src/html.h\n'
    patch_header = 'diff --git a/src/html.h b/src/html.h\n'
    patch_index = 'index 511be8c..7f608ac 100644\n'
    patch_content = (
        source_sha_comment + patch_header + patch_index + ''.join(diff_lines)
    )
    with open(PATCH_FILE, 'w', encoding='utf-8') as out:
        out.write(patch_content)
    print(
        "Successfully auto-generated single-hunk patch "
        f"(SHA256: {sha256_hash[:8]}) at {PATCH_FILE}!"
    )
else:
    print("Warning: Diff was empty!")

if os.path.exists(new_html_h):
    os.remove(new_html_h)

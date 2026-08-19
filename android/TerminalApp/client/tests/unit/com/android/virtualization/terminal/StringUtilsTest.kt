/*
 * Copyright (C) 2026 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

package com.android.virtualization.terminal

import com.google.common.truth.Truth.assertThat
import org.junit.Test
import org.junit.runner.RunWith
import org.junit.runners.JUnit4

@RunWith(JUnit4::class)
class StringUtilsTest {

    @Test
    fun testIsControlChar_c0ControlChars_returnsTrue() {
        val c0Chars = charArrayOf('\u0000', '\u0001', '\t', '\n', '\r', '\u001F')
        for (c in c0Chars) {
            assertThat(StringUtils.isControlChar(c)).isTrue()
        }
    }

    @Test
    fun testIsControlChar_delChar_returnsTrue() {
        assertThat(StringUtils.isControlChar('\u007F')).isTrue()
    }

    @Test
    fun testIsControlChar_c1ControlChars_returnsTrue() {
        val c1Chars = charArrayOf('\u0080', '\u0085', '\u009F')
        for (c in c1Chars) {
            assertThat(StringUtils.isControlChar(c)).isTrue()
        }
    }

    @Test
    fun testIsControlChar_bidiControlChars_returnsTrue() {
        val bidiChars =
            charArrayOf(
                '\u200E', // LRM
                '\u200F', // RLM
                '\u202A', // LRE
                '\u202B', // RLE
                '\u202C', // PDF
                '\u202D', // LRO
                '\u202E', // RLO
                '\u2066', // LRI
                '\u2067', // RLI
                '\u2068', // FSI
                '\u2069', // PDI
            )
        for (c in bidiChars) {
            assertThat(StringUtils.isControlChar(c)).isTrue()
        }
    }

    @Test
    fun testIsControlChar_zeroWidthAndInvisibleChars_returnsTrue() {
        val invisibleChars =
            charArrayOf(
                '\u200B', // ZWSP
                '\u200C', // ZWNJ
                '\u200D', // ZWJ
                '\uFEFF', // BOM / ZWNBSP
                '\u00AD', // Soft Hyphen
            )
        for (c in invisibleChars) {
            assertThat(StringUtils.isControlChar(c)).isTrue()
        }
    }

    @Test
    fun testIsControlChar_normalChars_returnsFalse() {
        val normalChars = charArrayOf('a', 'Z', '0', ' ', '-', '_', '.', '/', 'é', '文', '字')
        for (c in normalChars) {
            assertThat(StringUtils.isControlChar(c)).isFalse()
        }
    }

    @Test
    fun testContainsControlChars_withControlChars_returnsTrue() {
        assertThat(StringUtils.containsControlChars("hello\nworld")).isTrue()
        assertThat(StringUtils.containsControlChars("hello\rworld")).isTrue()
        assertThat(StringUtils.containsControlChars("hello\u0000world")).isTrue()
        assertThat(StringUtils.containsControlChars("hello\u007Fworld")).isTrue()
        assertThat(StringUtils.containsControlChars("hello\u0085world")).isTrue()
    }

    @Test
    fun testContainsControlChars_withBidiChars_returnsTrue() {
        // Bidi RLO spoofing attack: file.sh\u202Eptx.t
        assertThat(StringUtils.containsControlChars("file.sh\u202Eptx.t")).isTrue()
        assertThat(StringUtils.containsControlChars("test\u200E.py")).isTrue()
    }

    @Test
    fun testContainsControlChars_withZeroWidthChars_returnsTrue() {
        // Zero-width space homograph attack: index\u200B.js
        assertThat(StringUtils.containsControlChars("index\u200B.js")).isTrue()
        assertThat(StringUtils.containsControlChars("script\uFEFF.sh")).isTrue()
    }

    @Test
    fun testContainsControlChars_normalStrings_returnsFalse() {
        assertThat(StringUtils.containsControlChars("")).isFalse()
        assertThat(StringUtils.containsControlChars("hello.py")).isFalse()
        assertThat(StringUtils.containsControlChars("scripts/test.sh")).isFalse()
        assertThat(StringUtils.containsControlChars("file.txt ")).isFalse()
        assertThat(StringUtils.containsControlChars("文档.txt")).isFalse()
        assertThat(StringUtils.containsControlChars("café.pdf")).isFalse()
    }
}

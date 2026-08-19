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

/** Utility functions for string validation and sanitization. */
object StringUtils {
    /**
     * Returns true if [c] is a control character (C0/C1), a Unicode Bidi control character, or a
     * zero-width / invisible character.
     */
    fun isControlChar(c: Char): Boolean {
        // C0 (0..31), DEL (127), and C1 (128..159) control characters
        if (Character.isISOControl(c)) return true

        // Unicode Bidi control characters:
        // U+200E (LRM), U+200F (RLM), U+202A..U+202E (LRE, RLE, PDF, LRO, RLO),
        // U+2066..U+2069 (LRI, RLI, FSI, PDI)
        if (c in '\u200E'..'\u200F' || c in '\u202A'..'\u202E' || c in '\u2066'..'\u2069') {
            return true
        }

        // Zero-width and invisible characters:
        // U+200B..U+200D (ZWSP, ZWNJ, ZWJ), U+FEFF (BOM/ZWNBSP), U+00AD (Soft Hyphen)
        if (c in '\u200B'..'\u200D' || c == '\uFEFF' || c == '\u00AD') {
            return true
        }

        return false
    }

    /** Returns true if [s] contains any control, Bidi, or zero-width characters. */
    fun containsControlChars(s: String): Boolean = s.any { isControlChar(it) }
}

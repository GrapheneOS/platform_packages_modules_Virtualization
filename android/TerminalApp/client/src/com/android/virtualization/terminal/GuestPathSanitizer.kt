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

import java.nio.file.Paths

/**
 * Utility for sanitizing and validating guest VM destination paths.
 *
 * Guarantees that all destination paths resolve strictly within the `/home/droid` user home
 * directory and protects against directory traversal, control character injection, and invalid
 * segments.
 */
object GuestPathSanitizer {
    const val GUEST_HOME_DIR: String = "/home/droid"

    /**
     * Checks whether a path component or file display name is valid and free of dangerous
     * characters.
     */
    fun isValidSegmentName(name: String): Boolean {
        return name.isNotEmpty() &&
            name != "." &&
            name != ".." &&
            !name.contains('/') &&
            !name.contains('\\') &&
            !StringUtils.containsControlChars(name)
    }

    /** Checks whether the given [path] resolves under the user's home directory (`/home/droid`). */
    fun isUnderHome(path: String): Boolean {
        val normalized =
            try {
                Paths.get(path).normalize().toString()
            } catch (e: Exception) {
                return false
            }
        return normalized == GUEST_HOME_DIR || normalized.startsWith("$GUEST_HOME_DIR/")
    }

    /**
     * Validates and sanitizes a [relativePath] into an absolute guest path under `/home/droid/`.
     *
     * @param relativePath Destination path relative to `/home/droid/`. Must not start with `'/'`.
     * @return Fully qualified normalized destination path starting with `/home/droid/`.
     * @throws IllegalArgumentException If [relativePath] is empty, blank, starts with `'/'`, or
     *   contains illegal characters.
     * @throws SecurityException If [relativePath] attempts directory traversal (`..`) escaping
     *   `/home/droid`.
     */
    fun sanitize(relativePath: String): String {
        val cleanPath = relativePath.trimEnd('\r', '\n')
        require(cleanPath.isNotBlank()) { "Destination path must not be empty or blank" }
        require(!cleanPath.startsWith("/")) {
            "Destination path must be relative to $GUEST_HOME_DIR (cannot start with '/')"
        }

        // Normalize first to detect path traversal regardless of trailing / or /.
        val normalized = Paths.get(cleanPath).normalize().toString()
        if (normalized == ".." || normalized.startsWith("../")) {
            throw SecurityException(
                "Access denied: Path '$relativePath' attempts directory traversal outside of $GUEST_HOME_DIR"
            )
        }

        require(!cleanPath.endsWith("/")) {
            "Destination path must target a file and cannot end with '/'"
        }
        require(cleanPath != "." && !cleanPath.endsWith("/.")) {
            "Destination path must target a file and cannot be a directory (cannot end with '.')"
        }

        val segments = normalized.split('/')
        for (segment in segments) {
            if (!isValidSegmentName(segment)) {
                throw IllegalArgumentException("Invalid or illegal path segment in '$relativePath'")
            }
        }

        return "$GUEST_HOME_DIR/$normalized"
    }
}

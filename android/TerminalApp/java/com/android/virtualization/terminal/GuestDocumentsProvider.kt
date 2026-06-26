/*
 * Copyright 2026 The Android Open Source Project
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

import android.database.Cursor
import android.database.MatrixCursor
import android.os.Bundle
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsProvider
import android.util.Log
import android.webkit.MimeTypeMap
import com.android.system.virtualmachine.flags.Flags
import com.android.virtualization.terminal.new2.core.VmController
import java.io.FileNotFoundException
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * Implements the [DocumentsProvider] to serve the guest VM's filesystem to the DocumentsUI.
 *
 * This class retrieves the active [SftpClient] dynamically from [VmController] to execute queries.
 * The client's lifecycle and resource cleanup are managed by the VM lifecycle controllers.
 *
 * Override methods like [queryRoots], [queryDocument], and [queryChildDocuments] are invoked by the
 * framework on arbitrary Binder threads. File streaming operations, like [openDocument], must
 * offload heavy network and JNI disk I/O to background worker threads or coroutine dispatchers to
 * avoid blocking the Binder thread pool.
 */
class GuestDocumentsProvider : DocumentsProvider() {

    private val providerScope = CoroutineScope(SupervisorJob() + Dispatchers.Main)

    override fun onCreate(): Boolean {
        Log.d(TAG, "GuestDocumentsProvider onCreate")
        val ctx = context ?: return true

        // Observe the SFTP client changes and notify the system that the roots have changed.
        providerScope.launch {
            VmController.sftpClient.collect { client ->
                Log.d(TAG, "SFTP client state changed: $client. Notifying provider roots changed.")
                ctx.contentResolver.notifyChange(
                    DocumentsContract.buildRootsUri(Constants.GUEST_DOCUMENTS_PROVIDER_AUTHORITY),
                    null,
                )
            }
        }
        return true
    }

    override fun queryRoots(projection: Array<out String>?): Cursor {
        Log.d(TAG, "queryRoots")
        val cursor = MatrixCursor(projection ?: DEFAULT_ROOT_PROJECTION)
        val ctx = context ?: return cursor
        if (!Flags.guestFileSharing() || !InstalledImage.getDefault(ctx).isInstalled()) {
            Log.d(TAG, "Guest file sharing is disabled or VM is not installed. Hiding root.")
            return cursor
        }
        val rootTitle = ctx.getString(R.string.guest_documents_root_title)
        val rootSummary = ctx.getString(R.string.guest_documents_root_summary)

        cursor.newRow().apply {
            add(DocumentsContract.Root.COLUMN_ROOT_ID, ROOT_ID)
            add(DocumentsContract.Root.COLUMN_SUMMARY, rootSummary)
            add(DocumentsContract.Root.COLUMN_TITLE, rootTitle)
            add(DocumentsContract.Root.COLUMN_FLAGS, 0)
            add(DocumentsContract.Root.COLUMN_DOCUMENT_ID, ROOT_DOCUMENT_ID)
            add(DocumentsContract.Root.COLUMN_ICON, R.drawable.ic_terminal)
        }
        return cursor
    }

    override fun queryDocument(documentId: String?, projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(projection ?: DEFAULT_DOCUMENT_PROJECTION)
        val ctx = context ?: return cursor
        val id = documentId ?: ROOT_DOCUMENT_ID

        if (id == ROOT_DOCUMENT_ID) {
            val rootTitle = ctx.getString(R.string.guest_documents_root_title)
            cursor.newRow().apply {
                add(DocumentsContract.Document.COLUMN_DOCUMENT_ID, ROOT_DOCUMENT_ID)
                add(DocumentsContract.Document.COLUMN_DISPLAY_NAME, rootTitle)
                add(
                    DocumentsContract.Document.COLUMN_MIME_TYPE,
                    DocumentsContract.Document.MIME_TYPE_DIR,
                )
                add(DocumentsContract.Document.COLUMN_FLAGS, 0)
                add(DocumentsContract.Document.COLUMN_SIZE, null)
                add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, 0L)
            }
            return cursor
        }

        val client = getSftpClient()
        if (client == null) {
            throw FileNotFoundException(ctx.getString(R.string.guest_documents_unavailable))
        }

        val resolvedPath = getCanonicalPath(id)
        try {
            val file = client.stat(resolvedPath)
            if (file == null) {
                throw FileNotFoundException("File not found")
            }
            cursor.newRow().apply {
                add(DocumentsContract.Document.COLUMN_DOCUMENT_ID, resolvedPath)
                add(DocumentsContract.Document.COLUMN_DISPLAY_NAME, file.name)
                add(
                    DocumentsContract.Document.COLUMN_MIME_TYPE,
                    if (file.isDir) {
                        DocumentsContract.Document.MIME_TYPE_DIR
                    } else {
                        getMimeType(file.name)
                    },
                )
                add(DocumentsContract.Document.COLUMN_FLAGS, 0)
                add(DocumentsContract.Document.COLUMN_SIZE, if (file.isDir) null else file.size)
                add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, file.lastModified * 1000)
            }
        } catch (e: Exception) {
            Log.e(TAG, "Failed to query document", e)
            throw FileNotFoundException("Failed to query document: ${e.message}")
        }
        return cursor
    }

    override fun queryChildDocuments(
        parentDocumentId: String?,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val cursor = MatrixCursor(projection ?: DEFAULT_DOCUMENT_PROJECTION)
        val ctx = context ?: return cursor

        val parentId = parentDocumentId ?: ROOT_DOCUMENT_ID

        val client = getSftpClient()
        if (client == null) {
            // Return empty list of files, but set EXTRA_INFO to display the status message in the
            // UI
            val extras = Bundle()
            val msg = ctx.getString(R.string.guest_documents_unavailable)
            extras.putString(DocumentsContract.EXTRA_INFO, msg)
            cursor.setExtras(extras)
            return cursor
        }

        val resolvedPath = getCanonicalPath(parentId)
        try {
            val files = client.listDir(resolvedPath)
            val baseResolvedPath = resolvedPath.removeSuffix("/")
            for (file in files) {
                val childId = "$baseResolvedPath/${file.name}"
                cursor.newRow().apply {
                    add(DocumentsContract.Document.COLUMN_DOCUMENT_ID, childId)
                    add(DocumentsContract.Document.COLUMN_DISPLAY_NAME, file.name)
                    add(
                        DocumentsContract.Document.COLUMN_MIME_TYPE,
                        if (file.isDir) {
                            DocumentsContract.Document.MIME_TYPE_DIR
                        } else {
                            getMimeType(file.name)
                        },
                    )
                    add(DocumentsContract.Document.COLUMN_FLAGS, 0)
                    add(DocumentsContract.Document.COLUMN_SIZE, if (file.isDir) null else file.size)
                    add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, file.lastModified * 1000)
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "Failed to query child documents", e)
            val extras = Bundle()
            extras.putString(DocumentsContract.EXTRA_INFO, "Failed to load files: ${e.message}")
            cursor.setExtras(extras)
        }
        return cursor
    }

    private fun getCanonicalPath(documentId: String): String {
        return if (documentId == ROOT_DOCUMENT_ID) HOME_DIR else documentId
    }

    private fun getMimeType(filename: String): String {
        // We avoid MimeTypeMap.getFileExtensionFromUrl() because it expects a fully-formatted URL.
        // If a filename contains special characters (such as spaces, hashes '#', or question marks
        // '?'),
        // the URL parsing fails and returns an empty extension, failing to resolve the MIME type.
        val extension = filename.substringAfterLast('.', "")
        if (extension.isNotEmpty()) {
            val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension.lowercase())
            if (type != null) {
                return type
            }
        }
        return "application/octet-stream"
    }

    /**
     * Encapsulates the lifecycle of a Linux pipe used for file reading. Automatically handles
     * cancellation, ensures the write end is closed, and cleans up the read end on JNI initiation
     * failures.
     */
    private inline fun openReadPipe(
        signal: CancellationSignal?,
        streamBlock: (writeEnd: ParcelFileDescriptor) -> Unit,
    ): ParcelFileDescriptor {
        val pipe =
            try {
                ParcelFileDescriptor.createPipe()
            } catch (e: IOException) {
                throw FileNotFoundException("Failed to create read pipe: ${e.message}")
            }

        val (readEnd, writeEnd) = pipe

        signal?.setOnCancelListener {
            Log.i(TAG, "Cancellation signal received. Aborting read.")
            try {
                readEnd.close()
            } catch (e: IOException) {
                Log.w(TAG, "Failed to close readEnd on cancellation", e)
            }
        }

        try {
            streamBlock(writeEnd)
        } catch (e: Exception) {
            // If initiation fails, clean up the readEnd to prevent leaks
            try {
                readEnd.close()
            } catch (closeException: IOException) {
                Log.w(TAG, "Failed to close readEnd on read failure", closeException)
            }
            throw e // Re-throw the original exception
        } finally {
            // Clear the listener to prevent strong reference memory leaks
            signal?.setOnCancelListener(null)

            // Always close our local wrapper reference to writeEnd
            try {
                writeEnd.close()
            } catch (e: IOException) {
                Log.w(TAG, "Failed to close local writeEnd", e)
            }
        }

        return readEnd
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        signal: CancellationSignal?,
    ): ParcelFileDescriptor {
        Log.d(TAG, "openDocument with mode: $mode")
        signal?.throwIfCanceled()

        // TODO(b/512201480): Currently we only support read-only ("r") mode.
        if (mode != "r") {
            throw IllegalArgumentException(
                "Unsupported mode: $mode. Only read-only ('r') is supported."
            )
        }

        val ctx = context ?: throw FileNotFoundException("Context is null")
        val client =
            getSftpClient()
                ?: throw FileNotFoundException(ctx.getString(R.string.guest_documents_unavailable))

        val resolvedPath = getCanonicalPath(documentId)

        return openReadPipe(signal) { writeEnd ->
            try {
                client.readFile(resolvedPath, writeEnd)
            } catch (e: SecurityException) {
                throw e // Re-throw SecurityException directly to inform the OS / DocumentsUI
            } catch (e: Exception) {
                Log.e(TAG, "Failed to initiate file reading", e)
                throw FileNotFoundException("Failed to read file: ${e.message}")
            }
        }
    }

    companion object {
        private const val TAG = "GuestDocumentsProvider"
        private const val ROOT_ID = "guest_root"
        private const val ROOT_DOCUMENT_ID = "root"
        private const val HOME_DIR = "/home/droid"

        private fun getSftpClient(): SftpClient? = VmController.getSftpClient()

        private val DEFAULT_ROOT_PROJECTION =
            arrayOf(
                DocumentsContract.Root.COLUMN_ROOT_ID,
                DocumentsContract.Root.COLUMN_SUMMARY,
                DocumentsContract.Root.COLUMN_TITLE,
                DocumentsContract.Root.COLUMN_FLAGS,
                DocumentsContract.Root.COLUMN_DOCUMENT_ID,
                DocumentsContract.Root.COLUMN_ICON,
            )

        private val DEFAULT_DOCUMENT_PROJECTION =
            arrayOf(
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_MIME_TYPE,
                DocumentsContract.Document.COLUMN_FLAGS,
                DocumentsContract.Document.COLUMN_SIZE,
                DocumentsContract.Document.COLUMN_LAST_MODIFIED,
            )
    }
}

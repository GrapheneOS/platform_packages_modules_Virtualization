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
import com.android.system.virtualmachine.flags.Flags
import java.io.FileNotFoundException

class GuestDocumentsProvider : DocumentsProvider() {

    override fun onCreate(): Boolean {
        Log.d(TAG, "GuestDocumentsProvider onCreate")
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
        Log.d(TAG, "queryDocument: $documentId")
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
                add(DocumentsContract.Document.COLUMN_SIZE, 0L)
                add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, 0L)
            }
        }
        // TODO(b/512201480): Integrate with SftpClient to query actual document metadata.
        return cursor
    }

    override fun queryChildDocuments(
        parentDocumentId: String?,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        Log.d(TAG, "queryChildDocuments: $parentDocumentId")
        val cursor = MatrixCursor(projection ?: DEFAULT_DOCUMENT_PROJECTION)
        val ctx = context ?: return cursor

        // Return empty list of files, but set EXTRA_INFO to display the status message in the UI
        val extras = Bundle()
        val msg = ctx.getString(R.string.guest_documents_unavailable)
        extras.putString(DocumentsContract.EXTRA_INFO, msg)
        cursor.setExtras(extras)

        // TODO(b/512201480): Integrate with SftpClient to query actual child documents.
        return cursor
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        signal: CancellationSignal?,
    ): ParcelFileDescriptor {
        Log.d(TAG, "openDocument: $documentId")
        // TODO(b/512201480): Integrate with SftpClient to open and stream actual document content.
        val ctx = context ?: throw FileNotFoundException("Context is null")
        val msg = ctx.getString(R.string.guest_documents_unavailable)
        throw FileNotFoundException(msg)
    }

    companion object {
        private const val TAG = "GuestDocumentsProvider"
        private const val ROOT_ID = "guest_root"
        private const val ROOT_DOCUMENT_ID = "root"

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

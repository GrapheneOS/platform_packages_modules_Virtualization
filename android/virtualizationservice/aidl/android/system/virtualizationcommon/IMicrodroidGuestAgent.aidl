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
package android.system.virtualizationcommon;

import android.system.virtualizationcommon.ICEStoreKEK;

interface IMicrodroidGuestAgent {
    /**
     * Starts a vsock server to dump the VM's state, and return a port number for the listening
     * vsock. The guest agent must open a vsock server which accepts one client, and then sends VM's
     * dump to the client. Writing to the client vsock must be done within 5 seconds. Otherwise, the
     * requester may regard it as a timeout.
     *
     * TODO(b/395205629): Use IBinder::Interface::dump().
     */
    int startDumpVsockServer(in String[] args) = 1;

    /** Requests the VM to trim its memory usage. */
    @SuppressWarnings(value={"mixed-oneway"}) oneway void trimAsync() = 2;

    /** Called when a user is unlocked. */
    void userUnlocked(in int user_id, ICEStoreKEK per_user_kek) = 3;

    /**
     * Whether to start or stop adbd service in Microdroid guest.
     *
     * This function is only supported for debuggable Microdroid guests.
     */
    void startOrStopAdbd(in boolean start) = 4;

    /** Called when given {@code userId} is removed */
    void userRemoved(int userId) = 5;

    /** Called when given {@code userId} is locked */
    void userLocked(int userId) = 6;

    /** Called with list of active users to tell guest to prune any other users */
    void pruneUsers(in int[] users) = 7;
}

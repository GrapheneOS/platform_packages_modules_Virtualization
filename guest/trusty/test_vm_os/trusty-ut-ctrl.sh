#!/bin/sh
#
# Copyright (C) 2024 The Android Open Source Project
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

# Wait for the new test VM process to be present
sh /data/local/tmp/trusty_test_vm_os/trusty-wait-ready.sh > /dev/null 2>&1

# The Guest OS takes 10-15 seconds to let the Trusty kernel
# finish driver initialization and start up services (i.e. TIPC test ports).
sleep 15

start storageproxyd_test_vm_os > /dev/null 2>&1

# Run the test with a 10-minute timeout. This is kept below Tradefed's
# per-binary-timeout (15m in AndroidTest.xml) so that if a test hangs or deadlocks,
# this command times out gracefully and allows the teardown steps below to execute.
timeout 600 /data/local/tmp/trusty_test_vm_os/trusty-ut-ctrl -D VSOCK:${2:-$(getprop trusty.test_vm_os.vm_cid)}:0 "$1"
TEST_STATUS=$?

# Teardown existing running test VM
stop storageproxyd_test_vm_os > /dev/null 2>&1
killall storageproxyd_test_vm_os > /dev/null 2>&1 || true
sh /data/local/tmp/trusty_test_vm_os/trusty-vm-kill.sh > /dev/null 2>&1

# Wait until the old test VM is fully stopped
for i in $(seq 1 10); do
    if ! ps -ef | grep -qE "[t]rusty_test_vm_os_run"; then
        break
    fi
    sleep 1
done

#Return the actual test pass/fail code to Tradefed
exit $TEST_STATUS


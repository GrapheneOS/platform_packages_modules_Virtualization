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

package com.android.trusty.vm.benchmarks;

import static androidx.test.platform.app.InstrumentationRegistry.getInstrumentation;

import static com.google.common.truth.Truth.assertWithMessage;
import static com.google.common.truth.TruthJUnit.assume;

import android.os.Bundle;
import android.util.Log;

import com.android.compatibility.common.util.SystemUtil;
import com.android.microdroid.test.common.ProcessUtil;

import org.junit.Test;
import org.junit.runner.RunWith;
import org.junit.runners.JUnit4;

import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;

@RunWith(JUnit4.class)
public class TrustyVmBenchmarks {
    private static final String TAG = "TrustyVmBenchmarks";
    private static final String GUEST_MEMFD_NAME = "/memfd:crosvm_guest (deleted)";
    private static final String VMM_HEAP_NAME = "[anon:scudo:secondary]";
    private static final String VMM_HEAP_PRIMARY_NAME = "[anon:scudo:primary]";
    private static final String VMM_EXECUTABLE_NAME = "/apex/com.android.virt/bin/crosvm";
    private static final int ITERATIONS = 5;
    private static final long PVMFW_OFFSET = 0x0L;
    private static final long GUEST_VM_OFFSET = 0x400000L;

    @Test
    public void memoryStats() throws Exception {
        TrustyVmLauncherConfig config = TrustyVmLauncherConfig.SECURITY_VM;
        File kernelFile = new File(config.kernelPath);
        String fileName = kernelFile.getName();
        int dotIndex = fileName.lastIndexOf('.');
        String vmName = fileName.substring(0, dotIndex);
        assertWithMessage(config.kernelPath + " file does not exist")
                .that(kernelFile.exists())
                .isTrue();
        assume().withMessage(vmName + " kernel is empty")
                .that(kernelFile.length())
                .isGreaterThan(0L);
        List<Double> rssValues = new ArrayList<>();
        List<Double> dirtyValues = new ArrayList<>();
        List<Double> dirtyGuestVmValues = new ArrayList<>();
        List<Double> dirtyPvmfwValues = new ArrayList<>();
        List<Double> dirtyVmmValues = new ArrayList<>();

        for (int iter = 0; iter < ITERATIONS; iter++) {
            boolean booted = TrustyJni.bootVm(config.kernelPath, vmName);
            assertWithMessage(vmName + " failed to boot").that(booted).isTrue();
            Log.d(TAG, vmName + " started successfully");

            double[] stats;
            stats = getMemoryStats(vmName);

            assertWithMessage(vmName + " failed to shutdown").that(TrustyJni.shutdownVm()).isTrue();

            rssValues.add(stats[0]);
            dirtyValues.add(stats[1]);
            dirtyPvmfwValues.add(stats[2]);
            dirtyGuestVmValues.add(stats[3]);
            dirtyVmmValues.add(stats[4]);
        }

        double medianRss = calculateMedian(rssValues);
        double medianDirty = calculateMedian(dirtyValues);
        double medianDirtyPvmfw = calculateMedian(dirtyPvmfwValues);
        double medianDirtyGuestVm = calculateMedian(dirtyGuestVmValues);
        double medianDirtyVmm = calculateMedian(dirtyVmmValues);

        Bundle status = new Bundle();
        status.putDouble(config.vmName + "/memory/rss_mb", medianRss);
        status.putDouble(config.vmName + "/memory/dirty_mb", medianDirty);
        status.putDouble(config.vmName + "/memory/pvmfw_dirty_mb", medianDirtyPvmfw);
        status.putDouble(config.vmName + "/memory/guest_vm_dirty_mb", medianDirtyGuestVm);
        status.putDouble(config.vmName + "/memory/vmm_dirty_mb", medianDirtyVmm);

        getInstrumentation().sendStatus(0, status);
    }

    private double[] getMemoryStats(String vmName) throws Exception {
        String pidStr = SystemUtil.runShellCommand("pidof -s crosvm_" + vmName).trim();
        assertWithMessage("crosvm_" + vmName + " process not found").that(pidStr).isNotEmpty();

        int pid = Integer.parseInt(pidStr);

        Map<String, Long> smaps =
                ProcessUtil.getProcessSmapsRollup(pid, SystemUtil::runShellCommand);

        long rssKb = smaps.getOrDefault("Rss", 0L);
        long sharedDirtyKb = smaps.getOrDefault("Shared_Dirty", 0L);
        long privateDirtyKb = smaps.getOrDefault("Private_Dirty", 0L);

        double rssMb = rssKb / 1024.0;
        double dirtyMb = (sharedDirtyKb + privateDirtyKb) / 1024.0;

        List<ProcessUtil.SMapEntry> memoryEntries =
                ProcessUtil.getProcessSmaps(pid, SystemUtil::runShellCommand);

        long dirtyPvmfwKb = 0;
        long dirtyGuestVmKb = 0;
        long dirtyVmmKb = 0;

        for (ProcessUtil.SMapEntry entry : memoryEntries) {
            if (GUEST_MEMFD_NAME.equals(entry.name)) {
                long privateDirty = entry.metrics.getOrDefault("Private_Dirty", 0L);
                if (entry.offset == PVMFW_OFFSET) {
                    dirtyPvmfwKb += privateDirty;
                } else if (entry.offset == GUEST_VM_OFFSET) {
                    dirtyGuestVmKb += privateDirty;
                }
            } else if (VMM_HEAP_NAME.equals(entry.name)
                    || VMM_HEAP_PRIMARY_NAME.equals(entry.name)
                    || VMM_EXECUTABLE_NAME.equals(entry.name)) {
                long privateDirty = entry.metrics.getOrDefault("Private_Dirty", 0L);
                dirtyVmmKb += privateDirty;
            }
        }

        double dirtyPvmfwMb = dirtyPvmfwKb / 1024.0;
        double dirtyGuestVmMb = dirtyGuestVmKb / 1024.0;
        double dirtyVmmMb = dirtyVmmKb / 1024.0;

        return new double[] {rssMb, dirtyMb, dirtyPvmfwMb, dirtyGuestVmMb, dirtyVmmMb};
    }

    private double calculateMedian(List<Double> values) {
        Collections.sort(values);
        int size = values.size();
        if (size % 2 == 0) {
            return (values.get(size / 2 - 1) + values.get(size / 2)) / 2.0;
        } else {
            return values.get(size / 2);
        }
    }
}

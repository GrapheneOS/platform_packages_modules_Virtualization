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

package com.android.virt.vm_multitenancy.testapp;

import static com.google.common.truth.Truth.assertThat;
import static com.google.common.truth.Truth.assertWithMessage;

import static org.junit.Assume.assumeTrue;

import android.app.Instrumentation;
import android.app.UiAutomation;
import android.system.virtualmachine.VirtualMachine;
import android.system.virtualmachine.VirtualMachineConfig;

import androidx.test.platform.app.InstrumentationRegistry;

import com.android.microdroid.test.device.MicrodroidDeviceTestBase;
import com.android.microdroid.testservice.ITestService;

import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.junit.runners.Parameterized;

import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.TimeUnit;

@RunWith(Parameterized.class)
public class VmCeStorageTests extends MicrodroidDeviceTestBase {
    private static final String TAG = "VmCeStorageTests";

    private static final int AVMUSERSTORAGESTATE_UNLOCKED = 0;

    private int mTestUserId = 99;

    @Parameterized.Parameter(0)
    public boolean mProtectedVm;

    @Parameterized.Parameter(1)
    public String mOs;

    @Parameterized.Parameters(name = "protectedVm={0},os={1}")
    public static Collection<Object[]> params() {
        List<Object[]> ret = new ArrayList<>();
        for (String os : SUPPORTED_OSES) {
            ret.add(new Object[] {true /* protectedVm */, os});
            ret.add(new Object[] {false /* protectedVm */, os});
        }
        return ret;
    }

    @Before
    public void setup() throws Exception {
        prepareTestSetup(mProtectedVm, mOs);
        assumeTrue("AVF CE Storage requires API 37", isApiLevel37Supported());

        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        uiAutomation.adoptShellPermissionIdentity();
        grantPermission(VirtualMachine.USE_CUSTOM_VIRTUAL_MACHINE_PERMISSION);
    }

    @After
    public void tearDown() {
        InstrumentationRegistry.getInstrumentation()
                .getUiAutomation()
                .dropShellPermissionIdentity();
        deleteAllExistingVMsByApp();
        revokePermission(VirtualMachine.USE_CUSTOM_VIRTUAL_MACHINE_PERMISSION);
    }

    private void unlockUser(VirtualMachine vm, int guestAgentPort, int userId) throws Exception {
        android.os.IBinder binder = vm.connectToVsockServer(guestAgentPort);
        android.system.virtualizationcommon.IGuestAgent agent =
                android.system.virtualizationcommon.IGuestAgent.Stub.asInterface(binder);
        android.os.IBinder microdroidBinder =
                agent.getAgentExtension(
                        android.system.virtualizationcommon.IMicrodroidGuestAgent.DESCRIPTOR);
        android.system.virtualizationcommon.IMicrodroidGuestAgent microdroidAgent =
                android.system.virtualizationcommon.IMicrodroidGuestAgent.Stub.asInterface(
                        microdroidBinder);
        if (microdroidAgent != null) {
            microdroidAgent.userUnlocked(
                    userId,
                    new android.system.virtualizationcommon.ICEStoreKEK.Stub() {
                        @Override
                        public byte[] getKEK() {
                            return null;
                        }

                        @Override
                        public void onKEKCreated(byte[] kek) {}
                    });
        }
    }

    @Test
    public void testCeStorageLifecycleSingleTenant() throws Exception {
        runCeStorageLifecycleTest("assets/vm_config_ce.json");
    }

    @Test
    public void testCeStorageLifecycleMultiTenant() throws Exception {
        runCeStorageLifecycleTest("assets/vm_config_ce_multi_tenant.json");
    }

    @Test
    public void testCeStorageLifecycle_rootTaskConfig_fails() throws Exception {
        boolean failed = false;
        try {
            runCeStorageLifecycleTest("assets/vm_config_ce_root_task.json");
        } catch (Exception e) {
            failed = true;
            android.util.Log.i(
                    TAG,
                    "Expected failure caught for root task CE config: "
                            + e.getMessage());
        }
        assertWithMessage(
                        "Expected CE storage lifecycle test to fail when using a root task"
                                + " config without tenant UID")
                .that(failed)
                .isTrue();
    }

    private void runCeStorageLifecycleTest(String configPath) throws Exception {

        // 1. Start VM with dm_default_key mode (setup is synchronous)
        android.content.Context helperCtx =
                getContext().createPackageContext("com.android.microdroid.test", 0);
        VirtualMachineConfig config =
                new VirtualMachineConfig.Builder(helperCtx)
                        .setPayloadConfigPath(configPath)
                        .setMemoryBytes(minMemoryRequired())
                        .setEncryptedStorageBytes(32 * 1024 * 1024)
                        .setDebugLevel(VirtualMachineConfig.DEBUG_LEVEL_FULL)
                        .setProtectedVm(mProtectedVm)
                        .build();

        java.util.concurrent.ExecutorService executor =
                java.util.concurrent.Executors.newSingleThreadExecutor();
        VirtualMachine vm = forceCreateNewVirtualMachine("test_ce_lifecycle_vm", config);

        CompletableFuture<String> pathUnlockedFuture = new CompletableFuture<>();
        CompletableFuture<Integer> guestAgentPortFuture = new CompletableFuture<>();

        VmEventListener listener =
                new VmEventListener() {
                    @Override
                    public void onGuestAgentRegistered(VirtualMachine vm, int port) {
                        guestAgentPortFuture.complete(port);
                    }

                    @Override
                    public void onPayloadReady(VirtualMachine vm) {
                        ITestService ts = null;
                        try {
                            ts =
                                    ITestService.Stub.asInterface(
                                            vm.connectToVsockServer(ITestService.PORT));

                            int port = guestAgentPortFuture.get(1, TimeUnit.MINUTES);
                            unlockUser(vm, port, mTestUserId);

                            ts.waitForStorageState(AVMUSERSTORAGESTATE_UNLOCKED);

                            String path = ts.getPerUserEncryptedStoragePath(mTestUserId);
                            pathUnlockedFuture.complete(path);
                        } catch (Exception e) {
                            android.util.Log.e(
                                    TAG, "Error in onPayloadReady", e);
                            pathUnlockedFuture.completeExceptionally(e);
                        } finally {
                            try {
                                if (ts != null) ts.quit();
                            } catch (Exception e) {
                                android.util.Log.e(TAG, "Failed to quit the test service", e);
                            }
                        }
                    }
                };

        try {
            vm.setCallback(executor, listener);
            vm.run();
            String actualPath = pathUnlockedFuture.get(5, TimeUnit.MINUTES);
            assertThat(actualPath).isNotNull();
            assertThat(actualPath).startsWith("/mnt/encryptedstore/users");
        } finally {
            try {
                vm.stop();
            } catch (Exception e) {
                android.util.Log.e(TAG, "Failed to stop VM", e);
            }
        }
    }
}

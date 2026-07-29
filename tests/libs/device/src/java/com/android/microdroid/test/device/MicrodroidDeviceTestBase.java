/*
 * Copyright (C) 2022 The Android Open Source Project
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
package com.android.microdroid.test.device;

import static android.content.pm.PackageManager.FEATURE_AUTOMOTIVE;
import static android.content.pm.PackageManager.FEATURE_LEANBACK;
import static android.content.pm.PackageManager.FEATURE_VIRTUALIZATION_FRAMEWORK;
import static android.content.pm.PackageManager.FEATURE_WATCH;

import static com.google.common.truth.Truth.assertThat;
import static com.google.common.truth.Truth.assertWithMessage;
import static com.google.common.truth.TruthJUnit.assume;

import static org.junit.Assert.assertThrows;
import static org.junit.Assume.assumeFalse;
import static org.junit.Assume.assumeTrue;

import android.app.ActivityManager;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Context;
import android.content.pm.PackageManager;
import android.net.ConnectivityManager;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.os.Build;
import android.os.ParcelFileDescriptor;
import android.os.SystemProperties;
import android.system.Os;
import android.system.virtualmachine.VirtualMachine;
import android.system.virtualmachine.VirtualMachineCallback;
import android.system.virtualmachine.VirtualMachineConfig;
import android.system.virtualmachine.VirtualMachineException;
import android.system.virtualmachine.VirtualMachineManager;
import android.text.TextUtils;
import android.util.Log;

import androidx.annotation.CallSuper;
import androidx.test.core.app.ApplicationProvider;
import androidx.test.platform.app.InstrumentationRegistry;

import com.android.compatibility.common.util.FileUtils;
import com.android.internal.os.nano.StatsdConfigProto.AtomMatcher;
import com.android.internal.os.nano.StatsdConfigProto.EventMetric;
import com.android.internal.os.nano.StatsdConfigProto.FieldValueMatcher;
import com.android.internal.os.nano.StatsdConfigProto.SimpleAtomMatcher;
import com.android.internal.os.nano.StatsdConfigProto.StatsdConfig;
import com.android.microdroid.test.common.DeviceProperties;
import com.android.microdroid.test.common.MetricsProcessor;
import com.android.microdroid.testservice.ITestService;
import com.android.os.nano.AtomsProto;
import com.android.os.nano.StatsLog.ConfigMetricsReport;
import com.android.os.nano.StatsLog.ConfigMetricsReportList;
import com.android.os.nano.StatsLog.EventMetricData;
import com.android.os.nano.StatsLog.StatsLogReport;
import com.android.system.virtualmachine.flags.Flags;
import com.android.virt.vm_attestation.testservice.IAttestationService;
import com.android.virt.vm_attestation.testservice.IAttestationService.SigningResult;
import com.android.virt.vm_attestation.util.X509Utils;

import com.google.protobuf.nano.CodedOutputByteBufferNano;

import org.junit.function.ThrowingRunnable;

import java.io.BufferedReader;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.security.PublicKey;
import java.security.cert.Certificate;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;
import java.util.OptionalLong;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

public abstract class MicrodroidDeviceTestBase {
    private static final String TAG = "MicrodroidDeviceTestBase";
    private final String MAX_PERFORMANCE_TASK_PROFILE = "CPUSET_SP_TOP_APP";

    protected static final String KERNEL_VERSION = SystemProperties.get("ro.kernel.version");
    protected static final String[] GOOGLE_RKP_ROOT_CERTIFICATES = {
        "-----BEGIN CERTIFICATE-----\n"
                + "MIIFHDCCAwSgAwIBAgIJAPHBcqaZ6vUdMA0GCSqGSIb3DQEBCwUAMBsxGTAXBgNV"
                + "BAUTEGY5MjAwOWU4NTNiNmIwNDUwHhcNMjIwMzIwMTgwNzQ4WhcNNDIwMzE1MTgw"
                + "NzQ4WjAbMRkwFwYDVQQFExBmOTIwMDllODUzYjZiMDQ1MIICIjANBgkqhkiG9w0B"
                + "AQEFAAOCAg8AMIICCgKCAgEAr7bHgiuxpwHsK7Qui8xUFmOr75gvMsd/dTEDDJdS"
                + "Sxtf6An7xyqpRR90PL2abxM1dEqlXnf2tqw1Ne4Xwl5jlRfdnJLmN0pTy/4lj4/7"
                + "tv0Sk3iiKkypnEUtR6WfMgH0QZfKHM1+di+y9TFRtv6y//0rb+T+W8a9nsNL/ggj"
                + "nar86461qO0rOs2cXjp3kOG1FEJ5MVmFmBGtnrKpa73XpXyTqRxB/M0n1n/W9nGq"
                + "C4FSYa04T6N5RIZGBN2z2MT5IKGbFlbC8UrW0DxW7AYImQQcHtGl/m00QLVWutHQ"
                + "oVJYnFPlXTcHYvASLu+RhhsbDmxMgJJ0mcDpvsC4PjvB+TxywElgS70vE0XmLD+O"
                + "JtvsBslHZvPBKCOdT0MS+tgSOIfga+z1Z1g7+DVagf7quvmag8jfPioyKvxnK/Eg"
                + "sTUVi2ghzq8wm27ud/mIM7AY2qEORR8Go3TVB4HzWQgpZrt3i5MIlCaY504LzSRi"
                + "igHCzAPlHws+W0rB5N+er5/2pJKnfBSDiCiFAVtCLOZ7gLiMm0jhO2B6tUXHI/+M"
                + "RPjy02i59lINMRRev56GKtcd9qO/0kUJWdZTdA2XoS82ixPvZtXQpUpuL12ab+9E"
                + "aDK8Z4RHJYYfCT3Q5vNAXaiWQ+8PTWm2QgBR/bkwSWc+NpUFgNPN9PvQi8WEg5Um"
                + "AGMCAwEAAaNjMGEwHQYDVR0OBBYEFDZh4QB8iAUJUYtEbEf/GkzJ6k8SMB8GA1Ud"
                + "IwQYMBaAFDZh4QB8iAUJUYtEbEf/GkzJ6k8SMA8GA1UdEwEB/wQFMAMBAf8wDgYD"
                + "VR0PAQH/BAQDAgIEMA0GCSqGSIb3DQEBCwUAA4ICAQB8cMqTllHc8U+qCrOlg3H7"
                + "174lmaCsbo/bJ0C17JEgMLb4kvrqsXZs01U3mB/qABg/1t5Pd5AORHARs1hhqGIC"
                + "W/nKMav574f9rZN4PC2ZlufGXb7sIdJpGiO9ctRhiLuYuly10JccUZGEHpHSYM2G"
                + "tkgYbZba6lsCPYAAP83cyDV+1aOkTf1RCp/lM0PKvmxYN10RYsK631jrleGdcdkx"
                + "oSK//mSQbgcWnmAEZrzHoF1/0gso1HZgIn0YLzVhLSA/iXCX4QT2h3J5z3znluKG"
                + "1nv8NQdxei2DIIhASWfu804CA96cQKTTlaae2fweqXjdN1/v2nqOhngNyz1361mF"
                + "mr4XmaKH/ItTwOe72NI9ZcwS1lVaCvsIkTDCEXdm9rCNPAY10iTunIHFXRh+7KPz"
                + "lHGewCq/8TOohBRn0/NNfh7uRslOSZ/xKbN9tMBtw37Z8d2vvnXq/YWdsm1+JLVw"
                + "n6yYD/yacNJBlwpddla8eaVMjsF6nBnIgQOf9zKSe06nSTqvgwUHosgOECZJZ1Eu"
                + "zbH4yswbt02tKtKEFhx+v+OTge/06V+jGsqTWLsfrOCNLuA8H++z+pUENmpqnnHo"
                + "vaI47gC+TNpkgYGkkBT6B/m/U01BuOBBTzhIlMEZq9qkDWuM2cA5kW5V3FJUcfHn"
                + "w1IdYIg2Wxg7yHcQZemFQg==\n"
                + "-----END CERTIFICATE-----",
        "-----BEGIN CERTIFICATE-----\n"
                + "MIICIjCCAaigAwIBAgIRAISp0Cl7DrWK5/8OgN52BgUwCgYIKoZIzj0EAwMwUjEc"
                + "MBoGA1UEAwwTS2V5IEF0dGVzdGF0aW9uIENBMTEQMA4GA1UECwwHQW5kcm9pZDET"
                + "MBEGA1UECgwKR29vZ2xlIExMQzELMAkGA1UEBhMCVVMwHhcNMjUwNzE3MjIzMjE4"
                + "WhcNMzUwNzE1MjIzMjE4WjBSMRwwGgYDVQQDDBNLZXkgQXR0ZXN0YXRpb24gQ0Ex"
                + "MRAwDgYDVQQLDAdBbmRyb2lkMRMwEQYDVQQKDApHb29nbGUgTExDMQswCQYDVQQG"
                + "EwJVUzB2MBAGByqGSM49AgEGBSuBBAAiA2IABCPaI3FO3z5bBQo8cuiEas4HjqCt"
                + "G/mLFfRT0MsIssPBEEU5Cfbt6sH5yOAxqEi5QagpU1yX4HwnGb7OtBYpDTB57uH5"
                + "Eczm34A5FNijV3s0/f0UPl7zbJcTx6xwqMIRq6NCMEAwDwYDVR0TAQH/BAUwAwEB"
                + "/zAOBgNVHQ8BAf8EBAMCAQYwHQYDVR0OBBYEFFIyuyz7RkOb3NaBqQ5lZuA0QepA"
                + "MAoGCCqGSM49BAMDA2gAMGUCMETfjPO/HwqReR2CS7p0ZWoD/LHs6hDi422opifH"
                + "EUaYLxwGlT9SLdjkVpz0UUOR5wIxAIoGyxGKRHVTpqpGRFiJtQEOOTp/+s1GcxeY"
                + "uR2zh/80lQyu9vAFCj6E4AXc+osmRg==\n"
                + "-----END CERTIFICATE-----"
    };
    private static final long CONFIG_ID = "cts_config".hashCode();
    private static final String CONFIG_ID_STRING = String.valueOf(CONFIG_ID);
    private static final String SHELL_UID_STRING = String.valueOf(android.os.Process.SHELL_UID);

    protected static void uploadConfigForPushedAtoms(
            UiAutomation uiAutomation, String pkgName, int[] atomIds) throws Exception {
        StatsdConfig config = new StatsdConfig();
        config.id = CONFIG_ID;
        config.allowedLogSource = new String[] {"AID_SYSTEM", "AID_ROOT", "AID_STATSD", pkgName};

        List<AtomMatcher> atomMatchers = new ArrayList<>();
        List<EventMetric> eventMetrics = new ArrayList<>();

        for (int i = 0; i < atomIds.length; i++) {
            int atomId = atomIds[i];
            long nanoTime = System.nanoTime() + i;
            String matcherName = "Atom matcher " + nanoTime;
            String eventName = "Event " + nanoTime;

            SimpleAtomMatcher sam = new SimpleAtomMatcher();
            sam.atomId = atomId;
            sam.fieldValueMatcher = new FieldValueMatcher[0];

            AtomMatcher atomMatcher = new AtomMatcher();
            atomMatcher.id = matcherName.hashCode();
            atomMatcher.setSimpleAtomMatcher(sam);
            atomMatchers.add(atomMatcher);

            EventMetric eventMetric = new EventMetric();
            eventMetric.id = eventName.hashCode();
            eventMetric.what = matcherName.hashCode();
            eventMetrics.add(eventMetric);
        }

        config.atomMatcher = atomMatchers.toArray(new AtomMatcher[0]);
        config.eventMetric = eventMetrics.toArray(new EventMetric[0]);

        byte[] bytes = new byte[config.getSerializedSize()];
        CodedOutputByteBufferNano buffer = CodedOutputByteBufferNano.newInstance(bytes);
        config.writeTo(buffer);
        buffer.checkNoSpaceLeft();

        String cmd =
                String.join(" ", "cmd stats config update", SHELL_UID_STRING, CONFIG_ID_STRING);
        byte[] output = executeStatsdShellCommand(uiAutomation, cmd, bytes);
        assertThat(output).isEmpty();
    }

    protected static int getAtomId(AtomsProto.Atom atom) {
        if (atom.hasVmCreationRequested())
            return AtomsProto.Atom.VM_CREATION_REQUESTED_FIELD_NUMBER;
        if (atom.hasVmBooted()) return AtomsProto.Atom.VM_BOOTED_FIELD_NUMBER;
        if (atom.hasVmExited()) return AtomsProto.Atom.VM_EXITED_FIELD_NUMBER;
        return 0;
    }

    protected static void removeConfig(UiAutomation uiAutomation) {
        String cmd =
                String.join(" ", "cmd stats config remove", SHELL_UID_STRING, CONFIG_ID_STRING);
        try {
            byte[] output = executeStatsdShellCommand(uiAutomation, cmd, null);
            assertThat(output).isEmpty();
        } catch (Exception e) {
            throw new RuntimeException("Failed removeConfig", e);
        }
    }

    protected static void clearReports(UiAutomation uiAutomation) throws Exception {
        getReportList(uiAutomation);
    }

    private static ConfigMetricsReportList getReportList(UiAutomation uiAutomation)
            throws Exception {
        String cmd =
                String.join(
                        " ",
                        "cmd stats dump-report",
                        SHELL_UID_STRING,
                        CONFIG_ID_STRING,
                        "--include_current_bucket",
                        "--proto");
        byte[] output = executeStatsdShellCommand(uiAutomation, cmd, null);
        return ConfigMetricsReportList.parseFrom(output);
    }

    protected static List<EventMetricData> getEventMetricDataList(UiAutomation uiAutomation)
            throws Exception {
        ConfigMetricsReportList reportList = getReportList(uiAutomation);
        if (reportList.reports == null || reportList.reports.length == 0) {
            return new ArrayList<>();
        }
        List<EventMetricData> data = new ArrayList<>();
        for (ConfigMetricsReport report : reportList.reports) {
            if (report.metrics == null) {
                continue;
            }
            for (StatsLogReport metric : report.metrics) {
                if (metric.getEventMetrics() == null || metric.getEventMetrics().data == null) {
                    continue;
                }
                for (EventMetricData eventMetricData : metric.getEventMetrics().data) {
                    if (eventMetricData.atom != null) {
                        data.add(eventMetricData);
                    } else {
                        data.addAll(backfillAggregatedAtomsInEventMetric(eventMetricData));
                    }
                }
            }
        }
        data.sort(java.util.Comparator.comparing(e -> e.elapsedTimestampNanos));
        return data;
    }

    private static List<EventMetricData> backfillAggregatedAtomsInEventMetric(
            EventMetricData metricData) {
        if (metricData.aggregatedAtomInfo == null) {
            return new ArrayList<>();
        }
        List<EventMetricData> data = new ArrayList<>();
        com.android.os.nano.StatsLog.AggregatedAtomInfo atomInfo = metricData.aggregatedAtomInfo;
        for (long timestamp : atomInfo.elapsedTimestampNanos) {
            EventMetricData newMetricData = new EventMetricData();
            newMetricData.atom = atomInfo.atom;
            newMetricData.elapsedTimestampNanos = timestamp;
            data.add(newMetricData);
        }
        return data;
    }

    private static byte[] executeStatsdShellCommand(
            UiAutomation automation, String cmd, byte[] stdInBytes) throws Exception {
        ParcelFileDescriptor[] fds = automation.executeShellCommandRwe(cmd);
        ParcelFileDescriptor fdOut = fds[0];
        ParcelFileDescriptor fdIn = fds[1];
        ParcelFileDescriptor fdErr = fds[2];

        if (fdIn != null) {
            if (stdInBytes != null && stdInBytes.length > 0) {
                try (java.io.OutputStream fos =
                        new ParcelFileDescriptor.AutoCloseOutputStream(fdIn)) {
                    fos.write(stdInBytes);
                } catch (Exception e) {
                    Log.w(TAG, "Failed to write stdin for shell command: " + cmd, e);
                }
            } else {
                fdIn.close();
            }
        }

        byte[] out;
        try (InputStream fis = new ParcelFileDescriptor.AutoCloseInputStream(fdOut)) {
            out = FileUtils.readInputStreamFully(fis);
        }

        String err;
        try (InputStream fis = new ParcelFileDescriptor.AutoCloseInputStream(fdErr)) {
            err = new String(FileUtils.readInputStreamFully(fis));
        }

        if (!err.isEmpty()) {
            throw new RuntimeException("Command failed: " + cmd + "\nstderr: " + err);
        }
        return out;
    }

    private static final List<String> getSupportedOSes() {
        List<String> ret = new ArrayList<>();
        ret.add("microdroid");
        if (Build.VERSION.SDK_INT >= 35) {
            ret.add("microdroid_gki-android15-6.6");
        }
        if (Build.VERSION.SDK_INT >= 36) {
            ret.add("microdroid_16k");
        }
        return ret;
    }

    protected static final Set<String> SUPPORTED_OSES =
            Collections.unmodifiableSet(new HashSet<>(getSupportedOSes()));

    private static final long ONE_MEBI = 1024 * 1024;
    private static final long MIN_MEM_ARM64 = 170 * ONE_MEBI;
    private static final long MIN_MEM_X86_64 = 196 * ONE_MEBI;

    public static boolean isCuttlefish() {
        return getDeviceProperties().isCuttlefish();
    }

    private static boolean isCuttlefishArm64() {
        return getDeviceProperties().isCuttlefishArm64();
    }

    public static boolean isGoldfish() {
        return getDeviceProperties().isGoldfish();
    }

    private static boolean isGoldfishArm64() {
        return getDeviceProperties().isGoldfishArm64();
    }

    public static boolean isHwasan() {
        return getDeviceProperties().isHwasan();
    }

    public static boolean isUserBuild() {
        return getDeviceProperties().isUserBuild();
    }

    public static boolean isPkvmHypervisor() {
        return "kvm.arm-protected".equals(SystemProperties.get("ro.boot.hypervisor.version"));
    }

    public static String getMetricPrefix() {
        return MetricsProcessor.getMetricPrefix(getDeviceProperties().getMetricsTag());
    }

    private static DeviceProperties getDeviceProperties() {
        return DeviceProperties.create(SystemProperties::get);
    }

    protected final void grantPermission(String permission) {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        uiAutomation.grantRuntimePermission(
                instrumentation.getContext().getPackageName(), permission);
    }

    protected final void revokePermission(String permission) {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        uiAutomation.revokeRuntimePermission(
                instrumentation.getContext().getPackageName(), permission);
    }

    protected final void setMaxPerformanceTaskProfile() throws IOException {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        String cmd = "settaskprofile " + Os.gettid() + " " + MAX_PERFORMANCE_TASK_PROFILE;
        String out = runInShell(TAG, uiAutomation, cmd).trim();
        String expect = "Profile " + MAX_PERFORMANCE_TASK_PROFILE + " is applied successfully!";
        if (!expect.equals(out)) {
            throw new IOException("Could not apply max performance task profile: " + out);
        }
    }

    private final Context mCtx = ApplicationProvider.getApplicationContext();
    private boolean mProtectedVm;
    private String mOs;

    protected Context getContext() {
        return mCtx;
    }

    public VirtualMachineManager getVirtualMachineManager() {
        return mCtx.getSystemService(VirtualMachineManager.class);
    }

    public VirtualMachineConfig.Builder newVmConfigBuilderWithPayloadConfig(String configPath) {
        VirtualMachineConfig.Builder builder = new VirtualMachineConfig.Builder(mCtx);
        builder.setProtectedVm(mProtectedVm).setPayloadConfigPath(configPath);
        if (Build.VERSION.SDK_INT >= 35) {
            builder.setOs(os());
        }
        return builder;
    }

    public VirtualMachineConfig.Builder newVmConfigBuilderWithPayloadBinary(String binaryPath) {
        return new VirtualMachineConfig.Builder(mCtx)
                .setProtectedVm(mProtectedVm)
                .setOs(os())
                .setPayloadBinaryName(binaryPath);
    }

    protected final boolean isProtectedVm() {
        return mProtectedVm;
    }

    protected final String os() {
        return mOs;
    }

    /**
     * Creates a new virtual machine, potentially removing an existing virtual machine with given
     * name.
     */
    public VirtualMachine forceCreateNewVirtualMachine(String name, VirtualMachineConfig config)
            throws VirtualMachineException {
        final VirtualMachineManager vmm = getVirtualMachineManager();
        deleteVirtualMachineIfExists(name);
        return vmm.create(name, config);
    }

    protected void deleteVirtualMachineIfExists(String name) throws VirtualMachineException {
        VirtualMachineManager vmm = getVirtualMachineManager();
        boolean deleteExisting;
        try {
            deleteExisting = vmm.get(name) != null;
        } catch (VirtualMachineException e) {
            // VM exists, i.e. there are some files for it, but they could not be successfully
            // loaded.
            deleteExisting = true;
        }
        if (deleteExisting) {
            vmm.delete(name);
        }
    }

    protected void deleteAllExistingVMsByApp() {
        Context context = getContext();
        Path vmDir = Paths.get(context.getDataDir().getPath(), "vm");

        if (!Files.exists(vmDir)) {
            Log.w(
                    TAG,
                    "Deletion of all existing Vms requested, but VM directory does not exist"
                            + vmDir);
        }

        // Files.newDirectoryStream doesn't pass the O_CLOEXEC flag to the open syscall. This means
        // that the opened fd will be passed to the virtmgr, which will try to take ownership of it
        // and will get an selinux denial.
        // To avoid these denials we first collect the list of the VM names and only then call into
        // virtmgr.
        List<String> vmNames = new ArrayList<>();
        try (DirectoryStream<Path> stream = Files.newDirectoryStream(vmDir)) {
            // Iterate over all the VM directories to find names of the VM
            for (Path entry : stream) {
                if (Files.isDirectory(entry)) {
                    // subdirectoryName is the vm name!
                    String name = entry.getFileName().toString();
                    vmNames.add(name);
                }
            }
        } catch (Exception e) {
            Log.e(TAG, "Failed to collect list of VM names");
        }

        VirtualMachineManager vmm = getVirtualMachineManager();
        if (vmm == null) {
            Log.w(TAG, "VirtualMachineManager is not available");
            return;
        }

        for (String name : vmNames) {
            VirtualMachine vm;
            try {
                vm = vmm.get(name);
            } catch (VirtualMachineException e) {
                Log.w(TAG, "Failed to get VM " + name, e);
                continue;
            }
            if (vm == null) {
                Log.w(TAG, "VirtualMachineManager doesn't know about VM " + name);
                continue;
            }
            try {
                vm.close();
            } catch (Exception e) {
                Log.w(TAG, "Failed to close VM " + name, e);
            }
            try {
                vmm.delete(name);
                Log.i(TAG, "Deleted VM " + name);
            } catch (Exception e) {
                Log.w(TAG, "Failed to delete VM " + name, e);
            }
        }
        if (Build.VERSION.SDK_INT_FULL >= Build.VERSION_CODES_FULL.BAKLAVA_1) {
            vmm.testOnlyClearCache();
        }
    }

    public void prepareTestSetup(boolean protectedVm, String os) {
        assumeFeatureVirtualizationFramework();

        mProtectedVm = protectedVm;
        mOs = os;

        int capabilities = getVirtualMachineManager().getCapabilities();
        if (protectedVm) {
            assume().withMessage("Skip where protected VMs aren't supported")
                    .that(capabilities & VirtualMachineManager.CAPABILITY_PROTECTED_VM)
                    .isNotEqualTo(0);
        } else {
            assume().withMessage("Skip where VMs aren't supported")
                    .that(capabilities & VirtualMachineManager.CAPABILITY_NON_PROTECTED_VM)
                    .isNotEqualTo(0);
        }

        try {
            assume().withMessage("Skip where requested OS \"" + os() + "\" isn't supported")
                    .that(os())
                    .isIn(getVirtualMachineManager().getSupportedOSList());
        } catch (VirtualMachineException e) {
            Log.e(TAG, "Error getting supported OS list", e);
            throw new RuntimeException("Failed to get supported OS list.", e);
        }
    }

    protected boolean isNetworkConnected() {
        ConnectivityManager cm = mCtx.getSystemService(ConnectivityManager.class);
        Network network = cm.getActiveNetwork();
        NetworkCapabilities capabilities = cm.getNetworkCapabilities(network);
        return capabilities != null
                && capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                && capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED);
    }

    protected boolean shouldTestRkp() {
        PackageManager pm = getContext().getPackageManager();
        try {
            pm.getPackageInfo("com.google.android.gms", 0);

            // CN-GMS builds do not use the global Google RKP servers for attestation keys.
            return !pm.hasSystemFeature("cn.google.services");
        } catch (PackageManager.NameNotFoundException e) {
            return false;
        }
    }

    protected void assumeVmAttestationSupportedWithInternet() throws Exception {
        assume().withMessage("Internet connection is required for this test")
                .that(isNetworkConnected())
                .isTrue();
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        assume().withMessage("The RKP server hostname is not configured -- assume RKP disabled.")
                .that(runInShell(TAG, uiAutomation, "getprop remote_provisioning.hostname").trim())
                .isNotEmpty();
        assume().withMessage("AVF key provisioning is not supported on CF.")
                .that(isCuttlefish())
                .isFalse();
        // pVM remote attestation is only supported on protected VMs.
        assumeProtectedVM();
        ensureVmAttestationSupported();
    }

    protected void assumeFeatureVirtualizationFramework() {
        assume().withMessage("Device doesn't support AVF")
                .that(mCtx.getPackageManager().hasSystemFeature(FEATURE_VIRTUALIZATION_FRAMEWORK))
                .isTrue();
        int vendorApiLevel = getVendorApiLevel();
        boolean isGsi = isGsi();
        Log.i(TAG, "isGsi = " + isGsi + ", vendor api level = " + vendorApiLevel);
        assume().withMessage("GSI with vendor API level < 202404 may not support AVF")
                .that(isGsi && vendorApiLevel < 202404)
                .isFalse();

        assume().withMessage("AVF is not mandatory for API level < 35")
                .that(Build.VERSION.SDK_INT >= 35)
                .isTrue();
    }

    protected void assumeVsrCompliant() {
        boolean featureCheck =
                mCtx.getPackageManager().hasSystemFeature(FEATURE_WATCH)
                        || mCtx.getPackageManager().hasSystemFeature(FEATURE_AUTOMOTIVE)
                        || mCtx.getPackageManager().hasSystemFeature(FEATURE_LEANBACK);
        assume().withMessage("This device is not VSR compliant").that(featureCheck).isFalse();
    }

    protected boolean isGsi() {
        return new File("/system/system_ext/etc/init/init.gsi.rc").exists();
    }

    protected static int getVendorApiLevel() {
        return SystemProperties.getInt("ro.board.api_level", 0);
    }

    /**
     * @return The vendor API level that the device as a whole must conform to, this value should be
     *     available on both GRF and non-GRF devices.
     */
    protected static int getFirstVendorApiLevel() {
        return SystemProperties.getInt("ro.vendor.api_level", -1);
    }

    protected void assumeSupportedDevice() {
        assume().withMessage("Skip on 5.4 kernel. b/218303240")
                .that(KERNEL_VERSION)
                .isNotEqualTo("5.4");

        // Cuttlefish/Goldfish on Arm 64 doesn't and cannot support any form of virtualization,
        // so there's no point running any of these tests.
        assume().withMessage(
                        "Virtualization not supported on Arm64 Cuttlefish/Goldfish."
                                + " b/341889915")
                .that(isCuttlefishArm64() || isGoldfishArm64())
                .isFalse();
    }

    protected void assumeDebuggableBuild() {
        // SystemProperties can't be used due to the sepolicy denial.
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        assume().withMessage("Test requires debuggable build")
                .that(runInShell(TAG, uiAutomation, "getprop ro.debuggable").trim())
                .isEqualTo("1");
    }

    protected boolean isUpdatableVmSupported() throws VirtualMachineException {
        // Pre-36 OS doesn't have VirtualMachineManager#isUpdatableVmSupported.
        if (Build.VERSION.SDK_INT >= 35) {
            return getVirtualMachineManager().isUpdatableVmSupported();
        }
        return false;
    }

    // Sync with AndroidTest.xml that has the same check for faster skipping.
    protected void ensureVmAttestationSupported() throws Exception {
        // The first vendor API level is checked because VM attestation requires the VM DICE chain
        // to be ROM-rooted.
        int firstVendorApiLevel = getFirstVendorApiLevel();
        boolean isRemoteAttestationSupported = isRemoteAttestationSupported();
        if (firstVendorApiLevel >= 202504) {
            assertWithMessage(
                            "First vendor API '"
                                    + firstVendorApiLevel
                                    + "' (>=202504) must support VM remote attestation")
                    .that(isRemoteAttestationSupported)
                    .isTrue();
        } else {
            assumeTrue("Skip on VM remote attestation not supported", isRemoteAttestationSupported);
        }
    }

    protected boolean isRemoteAttestationSupported() throws VirtualMachineException {
        // Pre-36 OS doesn't have VirtualMachineManager#isRemoteAttestionSupported
        if (Build.VERSION.SDK_INT >= 35) {
            return getVirtualMachineManager().isRemoteAttestationSupported();
        }
        return false;
    }

    protected boolean isFeatureMultiTenantSupported() throws VirtualMachineException {
        return Build.VERSION.SDK_INT >= 35;
    }

    protected boolean isApiLevel37Supported() throws VirtualMachineException {
        return Build.VERSION.SDK_INT >= 37;
    }

    public abstract static class VmEventListener implements VirtualMachineCallback {
        public void onGuestAgentRegistered(VirtualMachine vm, int port) {}
        private ExecutorService mExecutorService = Executors.newSingleThreadExecutor();
        private OptionalLong mVcpuStartedNanoTime = OptionalLong.empty();
        private OptionalLong mKernelStartedNanoTime = OptionalLong.empty();
        private OptionalLong mInitStartedNanoTime = OptionalLong.empty();
        private OptionalLong mPayloadStartedNanoTime = OptionalLong.empty();
        private StringBuilder mConsoleOutput = new StringBuilder();
        private StringBuilder mLogOutput = new StringBuilder();
        private boolean mProcessedBootTimeMetrics = false;

        private synchronized void processBootTimeMetrics(String log) {
            if (!mVcpuStartedNanoTime.isPresent()) {
                mVcpuStartedNanoTime = OptionalLong.of(System.nanoTime());
            }
            if (log.contains("Starting payload...") && !mKernelStartedNanoTime.isPresent()) {
                mKernelStartedNanoTime = OptionalLong.of(System.nanoTime());
            }
            if (log.contains("Run /init as init process") && !mInitStartedNanoTime.isPresent()) {
                mInitStartedNanoTime = OptionalLong.of(System.nanoTime());
            }
            if (log.contains("microdroid_manager")
                    && log.contains("executing main task")
                    && !mPayloadStartedNanoTime.isPresent()) {
                mPayloadStartedNanoTime = OptionalLong.of(System.nanoTime());
            }
        }

        private void logVmOutputAndMonitorBootTimeMetrics(
                String tag, InputStream vmOutputStream, String name, StringBuilder result) {
            mProcessedBootTimeMetrics = true;
            new Thread(
                            () -> {
                                try {
                                    BufferedReader reader =
                                            new BufferedReader(
                                                    new InputStreamReader(vmOutputStream));
                                    String line;
                                    while ((line = reader.readLine()) != null
                                            && !Thread.interrupted()) {
                                        processBootTimeMetrics(line);
                                        Log.i(tag, name + ": " + line);
                                        result.append(line + "\n");
                                    }
                                } catch (Exception e) {
                                    Log.w(tag, name, e);
                                }
                            })
                    .start();
        }

        public void runToFinish(String logTag, VirtualMachine vm)
                throws VirtualMachineException, InterruptedException {
            vm.setCallback(mExecutorService, this);
            vm.run();
            if (vm.getConfig().isVmOutputCaptured()) {
                logVmOutputAndMonitorBootTimeMetrics(
                        logTag, vm.getConsoleOutput(), "Console", mConsoleOutput);
                logVmOutputAndMonitorBootTimeMetrics(logTag, vm.getLogOutput(), "Log", mLogOutput);
            }
            mExecutorService.awaitTermination(300, TimeUnit.SECONDS);
        }

        public OptionalLong getVcpuStartedNanoTime() {
            return mVcpuStartedNanoTime;
        }

        public OptionalLong getKernelStartedNanoTime() {
            return mKernelStartedNanoTime;
        }

        public OptionalLong getInitStartedNanoTime() {
            return mInitStartedNanoTime;
        }

        public OptionalLong getPayloadStartedNanoTime() {
            return mPayloadStartedNanoTime;
        }

        public String getConsoleOutput() {
            return mConsoleOutput.toString();
        }

        public String getLogOutput() {
            return mLogOutput.toString();
        }

        public boolean hasProcessedBootTimeMetrics() {
            return mProcessedBootTimeMetrics;
        }

        // Stopping a virtual machine is like pulling the plug on a real computer. VM may be left in
        // an inconsistent state.
        // For a graceful shutdown, request the payload to call {@code exit()} and wait for
        // VirtualMachineCallback#onPayloadFinished} to be called.
        protected void forceStop(VirtualMachine vm) {
            try {
                vm.stop();
            } catch (VirtualMachineException e) {
                throw new RuntimeException(e);
            }
        }

        @Override
        public void onPayloadStarted(VirtualMachine vm) {}

        @Override
        public void onPayloadReady(VirtualMachine vm) {}

        @Override
        public void onPayloadFinished(VirtualMachine vm, int exitCode) {}

        @Override
        public void onError(VirtualMachine vm, int errorCode, String message) {}

        @Override
        @CallSuper
        public void onStopped(VirtualMachine vm, int reason) {
            vm.clearCallback();
            mExecutorService.shutdown();
        }
    }

    public enum BootTimeMetric {
        TOTAL,
        VM_START,
        BOOTLOADER,
        KERNEL,
        USERSPACE,
    }

    public static class BootResult {
        public final boolean payloadStarted;
        public final int deathReason;
        public final long apiCallNanoTime;
        public final long endToEndNanoTime;

        public final boolean processedBootTimeMetrics;
        public final OptionalLong vcpuStartedNanoTime;
        public final OptionalLong kernelStartedNanoTime;
        public final OptionalLong initStartedNanoTime;
        public final OptionalLong payloadStartedNanoTime;

        public final String consoleOutput;
        public final String logOutput;

        BootResult(
                boolean payloadStarted,
                int deathReason,
                long apiCallNanoTime,
                long endToEndNanoTime,
                boolean processedBootTimeMetrics,
                OptionalLong vcpuStartedNanoTime,
                OptionalLong kernelStartedNanoTime,
                OptionalLong initStartedNanoTime,
                OptionalLong payloadStartedNanoTime,
                String consoleOutput,
                String logOutput) {
            this.apiCallNanoTime = apiCallNanoTime;
            this.payloadStarted = payloadStarted;
            this.deathReason = deathReason;
            this.endToEndNanoTime = endToEndNanoTime;
            this.processedBootTimeMetrics = processedBootTimeMetrics;
            this.vcpuStartedNanoTime = vcpuStartedNanoTime;
            this.kernelStartedNanoTime = kernelStartedNanoTime;
            this.initStartedNanoTime = initStartedNanoTime;
            this.payloadStartedNanoTime = payloadStartedNanoTime;
            this.consoleOutput = consoleOutput;
            this.logOutput = logOutput;
        }

        private long getVcpuStartedNanoTime() {
            return vcpuStartedNanoTime.getAsLong();
        }

        private long getKernelStartedNanoTime() {
            // pvmfw emits log at the end which is used to estimate the kernelStart time.
            // In case of no pvmfw run(non-protected mode), use vCPU started time instead.
            return kernelStartedNanoTime.orElse(vcpuStartedNanoTime.getAsLong());
        }

        private long getInitStartedNanoTime() {
            return initStartedNanoTime.getAsLong();
        }

        private long getPayloadStartedNanoTime() {
            return payloadStartedNanoTime.getAsLong();
        }

        public long getVMStartingElapsedNanoTime() {
            return getVcpuStartedNanoTime() - apiCallNanoTime;
        }

        public long getBootloaderElapsedNanoTime() {
            return getKernelStartedNanoTime() - getVcpuStartedNanoTime();
        }

        public long getKernelElapsedNanoTime() {
            return getInitStartedNanoTime() - getKernelStartedNanoTime();
        }

        public long getUserspaceElapsedNanoTime() {
            return getPayloadStartedNanoTime() - getInitStartedNanoTime();
        }

        public OptionalLong getBootTimeMetricNanoTime(BootTimeMetric metric) {
            if (metric == BootTimeMetric.TOTAL) {
                return OptionalLong.of(endToEndNanoTime);
            }

            if (processedBootTimeMetrics) {
                switch (metric) {
                    case VM_START:
                        return OptionalLong.of(getVMStartingElapsedNanoTime());
                    case BOOTLOADER:
                        return OptionalLong.of(getBootloaderElapsedNanoTime());
                    case KERNEL:
                        return OptionalLong.of(getKernelElapsedNanoTime());
                    case USERSPACE:
                        return OptionalLong.of(getUserspaceElapsedNanoTime());
                }
            }

            return OptionalLong.empty();
        }
    }

    public BootResult tryBootVm(String logTag, String vmName)
            throws VirtualMachineException, InterruptedException {
        VirtualMachine vm = getVirtualMachineManager().get(vmName);
        return tryBootVm(logTag, vm);
    }

    public BootResult tryBootVm(String logTag, VirtualMachine vm)
            throws VirtualMachineException, InterruptedException {
        final CompletableFuture<Boolean> payloadStarted = new CompletableFuture<>();
        final CompletableFuture<Integer> deathReason = new CompletableFuture<>();
        final CompletableFuture<Long> endTime = new CompletableFuture<>();
        VmEventListener listener =
                new VmEventListener() {
                    @Override
                    public void onPayloadStarted(VirtualMachine vm) {
                        endTime.complete(System.nanoTime());
                        payloadStarted.complete(true);
                        forceStop(vm);
                    }

                    @Override
                    public void onStopped(VirtualMachine vm, int reason) {
                        deathReason.complete(reason);
                        super.onStopped(vm, reason);
                    }
                };
        long apiCallNanoTime = System.nanoTime();
        listener.runToFinish(logTag, vm);
        return new BootResult(
                payloadStarted.getNow(false),
                deathReason.getNow(VmEventListener.STOP_REASON_INFRASTRUCTURE_ERROR),
                apiCallNanoTime,
                endTime.getNow(apiCallNanoTime) - apiCallNanoTime,
                listener.hasProcessedBootTimeMetrics(),
                listener.getVcpuStartedNanoTime(),
                listener.getKernelStartedNanoTime(),
                listener.getInitStartedNanoTime(),
                listener.getPayloadStartedNanoTime(),
                listener.getConsoleOutput(),
                listener.getLogOutput());
    }

    /** Execute a command. Returns stdout. */
    protected static String runInShell(String tag, UiAutomation uiAutomation, String command) {
        try (InputStream is =
                        new ParcelFileDescriptor.AutoCloseInputStream(
                                uiAutomation.executeShellCommand(command));
                ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            is.transferTo(out);
            String stdout = out.toString("UTF-8");
            Log.i(tag, "Got stdout : " + stdout);
            return stdout;
        } catch (IOException e) {
            Log.e(tag, "Error executing: " + command, e);
            throw new RuntimeException("Failed to run the command.", e);
        }
    }

    /** Execute a command. Returns the concatenation of stdout and stderr. */
    protected static String runInShellWithStderr(
            String tag, UiAutomation uiAutomation, String command) {
        ParcelFileDescriptor[] files = uiAutomation.executeShellCommandRwe(command);
        try (InputStream stdout = new ParcelFileDescriptor.AutoCloseInputStream(files[0]);
                InputStream stderr = new ParcelFileDescriptor.AutoCloseInputStream(files[2]);
                ByteArrayOutputStream out = new ByteArrayOutputStream()) {
            files[1].close(); // The command's stdin
            stdout.transferTo(out);
            stderr.transferTo(out);
            String output = out.toString("UTF-8");
            Log.i(tag, "Got stdout + stderr : " + output);
            return output;
        } catch (IOException e) {
            Log.e(tag, "Error executing: " + command, e);
            throw new RuntimeException("Failed to run the command.", e);
        }
    }

    protected void installApp(String apkName, String... additionalArgs) throws Exception {
        String apkFile = new File("/data/local/tmp/cts/microdroid/", apkName).getAbsolutePath();
        UiAutomation uai = InstrumentationRegistry.getInstrumentation().getUiAutomation();
        Log.i(TAG, "Installing apk " + apkFile);
        // We read the output of the shell command not only to see if it succeeds, but also to make
        // sure that the installation finishes. This avoids a race condition when test tries to
        // create a context of the installed package before the installation finished.
        String installCmd = "pm install " + String.join(" ", additionalArgs) + " " + apkFile;
        try (ParcelFileDescriptor pfd = uai.executeShellCommand(installCmd)) {
            try (InputStream is = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) {
                try (BufferedReader br = new BufferedReader(new InputStreamReader(is))) {
                    String line;
                    while ((line = br.readLine()) != null) {
                        Log.i(TAG, line);
                    }
                }
            }
        }
    }

    protected void uninstallApp(String packageName) {
        UiAutomation uai = InstrumentationRegistry.getInstrumentation().getUiAutomation();
        Log.i(TAG, "Uninstalling " + packageName);
        String uninstallCmd = "pm uninstall " + packageName;
        try (ParcelFileDescriptor pfd = uai.executeShellCommand(uninstallCmd)) {
            // Drain the output to make sure the command finishes
            try (InputStream is = new ParcelFileDescriptor.AutoCloseInputStream(pfd)) {
                try (BufferedReader br = new BufferedReader(new InputStreamReader(is))) {
                    String line;
                    while ((line = br.readLine()) != null) {
                        Log.i(TAG, line);
                    }
                }
            }
        } catch (IOException e) {
            // Ignore for uninstall. It might have failed if the package was not installed.
            Log.w(TAG, "Failed to uninstall " + packageName, e);
        }
    }

    // The function returns the list of pids that were killed
    protected static String kill(String tag, String processName) {
        Instrumentation instrumentation = InstrumentationRegistry.getInstrumentation();
        UiAutomation uiAutomation = instrumentation.getUiAutomation();
        uiAutomation.adoptShellPermissionIdentity();
        String pid = "";
        try {
            pid = runInShell(TAG, uiAutomation, "pidof " + processName).trim();
            if (TextUtils.isEmpty(pid)) {
                Log.i(tag, "Process " + processName + " isn't running. Skipping kill()");
                return pid;
            }

            String res = runInShellWithStderr(TAG, uiAutomation, "su 0 kill -9 " + pid).trim();
            if (TextUtils.isEmpty(res)) {
                Log.i(tag, "Process " + processName + " (pid=" + pid + ") is killed");
            } else {
                throw new RuntimeException("Failed to kill process. Is this a debuggable build?");
            }
        } finally {
            uiAutomation.dropShellPermissionIdentity();
        }
        return pid;
    }

    protected static class TestResults {
        public TestResults() {}

        public Exception mException;
        public Integer mAddInteger;
        public String mAppRunProp;
        public String mSublibRunProp;
        public String mExtraApkTestProp;
        public String mApkContentsPath;
        public String mEncryptedStoragePath;
        public long mEncryptedStorageSize;
        public String[] mEffectiveCapabilities;
        public int mUid;
        public String mFileContent;
        public byte[] mBcc;
        public long[] mTimings;
        public int mFileMode;
        public int mMountFlags;
        public String mConsoleInput;
        public byte[] mInstanceSecret;
        public int mPageSize;
        public byte[] mPayloadRpData;
        public boolean mIsNewInstance;
        public String mHostname;
        public String mEncryptedAssetsPath;
        public String mBuildId;
        public String mBuildVersionIncremental;
        public boolean mFileExists;

        public boolean mHasCpufreqPolicy0;
        public String mGuestKernelRelease;

        public int mCpuCount;

        public void assertNoException() {
            if (mException != null) {
                // Rethrow, wrapped in a new exception, so we get stack traces of the original
                // failure as well as the body of the test.
                throw new RuntimeException(mException);
            }
        }
    }

    protected SigningResult runVmAttestationService(
            String logTag, VirtualMachine vm, byte[] challenge, byte[] messageToSign)
            throws Exception {

        CompletableFuture<Exception> exception = new CompletableFuture<>();
        CompletableFuture<Boolean> payloadReady = new CompletableFuture<>();
        CompletableFuture<SigningResult> signingResultFuture = new CompletableFuture<>();
        VmEventListener listener =
                new VmEventListener() {
                    @Override
                    public void onPayloadReady(VirtualMachine vm) {
                        payloadReady.complete(true);
                        try {
                            IAttestationService service =
                                    IAttestationService.Stub.asInterface(
                                            vm.connectToVsockServer(IAttestationService.PORT));
                            signingResultFuture.complete(
                                    service.signWithAttestationKey(challenge, messageToSign));
                        } catch (Exception e) {
                            exception.complete(e);
                        } finally {
                            forceStop(vm);
                        }
                    }
                };
        listener.runToFinish(TAG, vm);

        assertWithMessage("Payload was never ready").that(payloadReady.getNow(false)).isTrue();
        assertWithMessage("There was an exception").that(exception.getNow(null)).isNull();
        SigningResult signingResult = signingResultFuture.getNow(null);
        assertWithMessage("Signing result is null").that(signingResult).isNotNull();
        return signingResult;
    }

    protected TestResults runVmTestService(
            String logTag, VirtualMachine vm, RunTestsAgainstTestService testsToRun)
            throws Exception {
        CompletableFuture<Boolean> payloadStarted = new CompletableFuture<>();
        CompletableFuture<Boolean> payloadReady = new CompletableFuture<>();
        CompletableFuture<Boolean> payloadFinished = new CompletableFuture<>();
        TestResults testResults = new TestResults();
        VmEventListener listener =
                new VmEventListener() {
                    ITestService mTestService = null;

                    private void initializeTestService(VirtualMachine vm) {
                        try {
                            mTestService =
                                    ITestService.Stub.asInterface(
                                            vm.connectToVsockServer(ITestService.PORT));
                            // Make sure linkToDeath works, and include it in the log in case it's
                            // helpful.
                            mTestService
                                    .asBinder()
                                    .linkToDeath(
                                            () -> Log.i(logTag, "ITestService binder died"), 0);
                        } catch (Exception e) {
                            testResults.mException = e;
                        }
                    }

                    private void testVMService(VirtualMachine vm) {
                        try {
                            if (mTestService == null) initializeTestService(vm);
                            testsToRun.runTests(mTestService, testResults);
                        } catch (Exception e) {
                            testResults.mException = e;
                        }
                    }

                    private void quitVMService() {
                        try {
                            mTestService.quit();
                        } catch (Exception e) {
                            testResults.mException = e;
                        }
                    }

                    @Override
                    public void onPayloadReady(VirtualMachine vm) {
                        Log.i(logTag, "onPayloadReady");
                        payloadReady.complete(true);
                        testVMService(vm);
                        quitVMService();
                    }

                    @Override
                    public void onPayloadStarted(VirtualMachine vm) {
                        Log.i(logTag, "onPayloadStarted");
                        payloadStarted.complete(true);
                    }

                    @Override
                    public void onPayloadFinished(VirtualMachine vm, int exitCode) {
                        Log.i(logTag, "onPayloadFinished: " + exitCode);
                        payloadFinished.complete(true);
                    }
                };

        listener.runToFinish(logTag, vm);
        assertWithMessage("Payload didn't start").that(payloadStarted.getNow(false)).isTrue();
        assertWithMessage("Payload was not ready").that(payloadStarted.getNow(false)).isTrue();
        assertWithMessage("Payload did not finish").that(payloadFinished.getNow(false)).isTrue();
        return testResults;
    }

    protected long getAvailableMemory() {
        ActivityManager am = getContext().getSystemService(ActivityManager.class);
        ActivityManager.MemoryInfo memoryInfo = new ActivityManager.MemoryInfo();
        am.getMemoryInfo(memoryInfo);
        return memoryInfo.availMem;
    }

    protected long minMemoryRequired() {
        assertWithMessage("Build.SUPPORTED_ABIS is empty").that(Build.SUPPORTED_ABIS).isNotEmpty();
        String primaryAbi = Build.SUPPORTED_ABIS[0];
        switch (primaryAbi) {
            case "x86_64":
                return MIN_MEM_X86_64;
            case "arm64-v8a":
            case "arm64-v8a-hwasan":
                return MIN_MEM_ARM64;
        }
        throw new AssertionError("Unsupported ABI: " + primaryAbi);
    }

    @FunctionalInterface
    protected interface RunTestsAgainstTestService {
        void runTests(ITestService testService, TestResults testResults) throws Exception;
    }

    protected void assumeFeatureEnabled(String featureName) throws Exception {
        assumeTrue(featureName + " not enabled", isFeatureEnabled(featureName));
    }

    protected boolean isFeatureEnabled(String featureName) throws Exception {
        return getVirtualMachineManager().isFeatureEnabled(featureName);
    }

    protected void assumeProtectedVM() {
        assumeTrue("Skip on non-protected VM", mProtectedVm);
    }

    protected void assumeNonProtectedVM() {
        assumeFalse("Skip on protected VM", mProtectedVm);
    }

    protected void verifyAttestationResult(
            SigningResult signingResult,
            byte[] challenge,
            String[] tenantPackageNames,
            String testAppPackageName,
            byte[] vmAttestationMessage)
            throws Exception {
        X509Certificate[] certs =
                X509Utils.validateAndParseX509CertChain(signingResult.certificateChain);
        boolean isAdvMultiTenancyEnabled = isFeatureEnabled("com.android.kvm.ADVANCE_MULTITENANCY");
        X509Utils.verifyAvfRelatedCerts(
                certs,
                challenge,
                testAppPackageName,
                tenantPackageNames,
                isAdvMultiTenancyEnabled);
        X509Utils.verifySignature(certs[0], vmAttestationMessage, signingResult.signature);
    }

    protected void assertRootIsRkpBacked(byte[] certificateChain) throws Exception {
        X509Certificate[] certs = X509Utils.validateAndParseX509CertChain(certificateChain);
        assertThat(certs).isNotEmpty();
        X509Certificate actualRoot = certs[certs.length - 1];

        PublicKey rootPubKey = actualRoot.getPublicKey();
        CertificateFactory certFactory = CertificateFactory.getInstance("X.509");
        boolean rootFound = false;
        for (String rootCertStr : GOOGLE_RKP_ROOT_CERTIFICATES) {
            Certificate rootCert =
                    certFactory.generateCertificate(
                            new ByteArrayInputStream(rootCertStr.getBytes(StandardCharsets.UTF_8)));
            if (Arrays.equals(rootCert.getPublicKey().getEncoded(), rootPubKey.getEncoded())) {
                rootFound = true;
                break;
            }
        }
        assertWithMessage("Attestation chain is not rooted in a production RKP key")
                .that(rootFound)
                .isTrue();
    }

    protected void runAndVerifyVmAttestationSucceeds(
            VirtualMachine vm,
            String tenantPackageName,
            String testAppPackageName,
            String vmAttestationMessage)
            throws Exception {
        byte[] challenge = new byte[32];
        java.util.Arrays.fill(challenge, (byte) 0xac);
        SigningResult signingResult =
                runVmAttestationService(TAG, vm, challenge, vmAttestationMessage.getBytes());
        assertWithMessage("VM attestation should succeed when network is available")
                .that(signingResult.status)
                .isEqualTo(com.android.virt.vm_attestation.testservice.IAttestationService
                                .AttestationStatus.OK);
        String[] tenantNames =
                tenantPackageName.isEmpty() ? new String[0] : new String[] {tenantPackageName};
        verifyAttestationResult(
                signingResult,
                challenge,
                tenantNames,
                testAppPackageName,
                vmAttestationMessage.getBytes());
    }

    protected BootResult tryBootVmWithConfig(VirtualMachineConfig config, String vmName)
            throws Exception {
        try (VirtualMachine ignored = forceCreateNewVirtualMachine(vmName, config)) {
            return tryBootVm(TAG, vmName);
        }
    }

    protected void assertThrowsVmException(ThrowingRunnable runnable, int code, String msg) {
        VirtualMachineException e = assertThrows(VirtualMachineException.class, runnable);
        if (Flags.virtualmachineexceptionCode()) {
            assertThat(e.getCode()).isEqualTo(code);
        } else if (msg != null) {
            assertThat(e).hasMessageThat().contains(msg);
        }
    }

    protected static boolean doesGuestFileExist(ITestService guestService, String absolutePath)
            throws Exception {
        java.util.Objects.requireNonNull(guestService, "guestService proxy must not be null");
        java.util.Objects.requireNonNull(absolutePath, "absolutePath must not be null");

        try {
            guestService.getFilePermissions(absolutePath);
            return true;
        } catch (android.os.ServiceSpecificException e) {
            if (e.errorCode == android.system.OsConstants.ENOENT
                    || "No such file or directory".equals(e.getMessage())) {
                return false;
            }
            throw e;
        }
    }
}

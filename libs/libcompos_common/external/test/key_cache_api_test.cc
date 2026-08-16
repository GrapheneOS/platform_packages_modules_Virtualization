// Copyright (C) 2026 The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#include <android-base/file.h>
#include <android-base/properties.h>
#include <gtest/gtest.h>
#include <unistd.h>

#include <cstring>

#include "proto/compos_key_cache.pb.h"
#include "verified_dex2oat/key_cache.h"

namespace {

class KeyCacheApiTest : public ::testing::Test {
protected:
    static void SetUpTestSuite() {
        if (!android::base::GetBoolProperty("ro.boot.hypervisor.protected_vm.supported", false)) {
            GTEST_SKIP() << "Device environment does not support CompOS pVMs. Skipping E2E tests.";
            return;
        }
        // Ensure a clean state before we start by deleting any existing cache.
        ACompOs_KeyCache_delete(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT);

        // Start a real compilation to ensure the VM and its key are ready.
        // We use staged-apex-compile instead of test-compile because test-compile
        // generates files in the 'test' instance folder, and the production code
        // uses the 'current' instance folder. staged-apex-compile provisions 'current'.
        system("/apex/com.android.compos/bin/composd_cmd staged-apex-compile");
        // Copy the current instance to dex2oat instance to mock the dex2oat instance.
        system("cp -r /data/misc/apexdata/com.android.compos/current "
               "/data/misc/apexdata/com.android.compos/dex2oat");
    }

    static void TearDownTestSuite() {
        // Clean up the cache, current, and dex2oat folders.
        ACompOs_KeyCache_delete(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT);
        system("rm -rf /data/misc/apexdata/com.android.compos/current");
        system("rm -rf /data/misc/apexdata/com.android.compos/dex2oat");
    }

    void SetUp() override {
        // Ensure cache is deleted before each test
        ACompOs_KeyCache_delete(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT);
    }

    int dummy_data_ = 42;
};

TEST_F(KeyCacheApiTest, Lifecycle) {
    // 1. Regenerate
    // This will hit the real system environment. It will execute the real compos_verify
    // binary to retrieve the public key from the pVM.
    auto sign_cb = [](void* user_data, const uint8_t* data [[maybe_unused]],
                      size_t len [[maybe_unused]], uint8_t* out_sig,
                      size_t* out_sig_len) -> ACompOs_KeyCache_Status {
        EXPECT_NE(user_data, nullptr);
        // Use a dummy signature of 64 bytes.
        memset(out_sig, 0xBB, 64);
        *out_sig_len = 64;
        return ACOMPOS_KEY_CACHE_STATUS_SUCCESS;
    };

    ACompOs_KeyCache_OdsignMetrics regen_metrics{};
    auto status = ACompOs_KeyCache_regenerate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, sign_cb,
                                              &dummy_data_, &regen_metrics);

    ASSERT_EQ(status, ACOMPOS_KEY_CACHE_STATUS_SUCCESS);
    EXPECT_GE(regen_metrics.hashing_time_ms, 0);
    EXPECT_GE(regen_metrics.key_regeneration_time_ms, 0);
    EXPECT_EQ(regen_metrics.key_regeneration_status, ACOMPOS_KEY_CACHE_STATUS_SUCCESS);

    // 2. Validate
    auto verify_cb = [](void* user_data, const uint8_t* data [[maybe_unused]],
                        size_t len [[maybe_unused]], const uint8_t* sig [[maybe_unused]],
                        size_t sig_len) -> ACompOs_KeyCache_Status {
        EXPECT_NE(user_data, nullptr);
        // Validate the dummy signature we wrote earlier.
        if (sig_len == 64 && sig[0] == 0xBB) {
            return ACOMPOS_KEY_CACHE_STATUS_SUCCESS;
        }
        return ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
    };

    ACompOs_KeyCache_OdsignMetrics val_metrics{};
    ASSERT_EQ(ACompOs_KeyCache_validate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, verify_cb,
                                        &dummy_data_, &val_metrics),
              ACOMPOS_KEY_CACHE_STATUS_SUCCESS);
    EXPECT_GE(val_metrics.hashing_time_ms, 0);
    EXPECT_GE(val_metrics.key_validation_time_ms, 0);
    EXPECT_EQ(val_metrics.key_validation_status, ACOMPOS_KEY_CACHE_STATUS_SUCCESS);

    // 3. Delete
    ASSERT_EQ(ACompOs_KeyCache_delete(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT),
              ACOMPOS_KEY_CACHE_STATUS_SUCCESS);

    // 4. Validate fails after delete
    ASSERT_NE(ACompOs_KeyCache_validate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, verify_cb,
                                        &dummy_data_, nullptr),
              ACOMPOS_KEY_CACHE_STATUS_SUCCESS);
}

// Test that validation fails when the signature callback returns failure.
TEST_F(KeyCacheApiTest, VerifyCallbackFailure) {
    // First regenerate to ensure we have a cache.
    auto sign_cb = [](void* user_data, const uint8_t* data [[maybe_unused]],
                      size_t len [[maybe_unused]], uint8_t* out_sig,
                      size_t* out_sig_len) -> ACompOs_KeyCache_Status {
        EXPECT_NE(user_data, nullptr);
        memset(out_sig, 0xBB, 64);
        *out_sig_len = 64;
        return ACOMPOS_KEY_CACHE_STATUS_SUCCESS;
    };
    auto status = ACompOs_KeyCache_regenerate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, sign_cb,
                                              &dummy_data_, nullptr);
    ASSERT_EQ(status, ACOMPOS_KEY_CACHE_STATUS_SUCCESS);

    // Now validate with a callback that always fails.
    auto verify_cb_fail = [](void* user_data [[maybe_unused]], const uint8_t* data [[maybe_unused]],
                             size_t len [[maybe_unused]], const uint8_t* sig [[maybe_unused]],
                             size_t sig_len [[maybe_unused]]) -> ACompOs_KeyCache_Status {
        return ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
    };

    ASSERT_EQ(ACompOs_KeyCache_validate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, verify_cb_fail,
                                        &dummy_data_, nullptr),
              ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE);
}

// Test that regeneration fails when the signing callback returns failure.
TEST_F(KeyCacheApiTest, SignCallbackFailure) {
    auto sign_cb_fail = [](void* user_data [[maybe_unused]], const uint8_t* data [[maybe_unused]],
                           size_t len [[maybe_unused]], uint8_t* out_sig [[maybe_unused]],
                           size_t* out_sig_len [[maybe_unused]]) -> ACompOs_KeyCache_Status {
        return ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE;
    };

    auto status = ACompOs_KeyCache_regenerate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, sign_cb_fail,
                                              &dummy_data_, nullptr);
    ASSERT_EQ(status, ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE);
}

// Test that validation fails when the environment hash in the cache does not match the current
// system environment.
TEST_F(KeyCacheApiTest, EnvironmentHashMismatch) {
    // First regenerate to ensure we have a cache.
    auto sign_cb = [](void* user_data, const uint8_t* data [[maybe_unused]],
                      size_t len [[maybe_unused]], uint8_t* out_sig,
                      size_t* out_sig_len) -> ACompOs_KeyCache_Status {
        EXPECT_NE(user_data, nullptr);
        memset(out_sig, 0xBB, 64);
        *out_sig_len = 64;
        return ACOMPOS_KEY_CACHE_STATUS_SUCCESS;
    };

    auto status = ACompOs_KeyCache_regenerate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, sign_cb,
                                              &dummy_data_, nullptr);
    ASSERT_EQ(status, ACOMPOS_KEY_CACHE_STATUS_SUCCESS);

    // Read the cache file and modify the environment hash.
    const char* cache_path = "/data/misc/odsign/key_cache/compos_dex2oat_key_cache";
    std::string file_content;
    ASSERT_TRUE(android::base::ReadFileToString(cache_path, &file_content));

    com::android::compos::proto::ComposKeyCache cache_proto;
    ASSERT_TRUE(cache_proto.ParseFromString(file_content));

    com::android::compos::proto::CompOSKeyDetails details_proto;
    ASSERT_TRUE(details_proto.ParseFromString(cache_proto.compos_key_details_blob()));

    // Modify the environment hash to simulate an environment change.
    details_proto.set_environment_hash("corrupted_or_changed_hash");

    std::string new_details_blob;
    ASSERT_TRUE(details_proto.SerializeToString(&new_details_blob));

    cache_proto.set_compos_key_details_blob(new_details_blob);

    std::string new_file_content;
    ASSERT_TRUE(cache_proto.SerializeToString(&new_file_content));
    ASSERT_TRUE(android::base::WriteStringToFile(new_file_content, cache_path));

    // Now validate with a valid callback.
    auto verify_cb = [](void* user_data, const uint8_t* data [[maybe_unused]],
                        size_t len [[maybe_unused]], const uint8_t* sig [[maybe_unused]],
                        size_t sig_len) -> ACompOs_KeyCache_Status {
        EXPECT_NE(user_data, nullptr);
        if (sig_len == 64 && sig[0] == 0xBB) {
            return ACOMPOS_KEY_CACHE_STATUS_SUCCESS;
        }
        return ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
    };

    // Expect INVALID_CACHE_SIGNATURE because the hash mismatch invalidates the cache.
    ASSERT_EQ(ACompOs_KeyCache_validate(ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT, verify_cb,
                                        &dummy_data_, nullptr),
              ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE);
}

} // namespace

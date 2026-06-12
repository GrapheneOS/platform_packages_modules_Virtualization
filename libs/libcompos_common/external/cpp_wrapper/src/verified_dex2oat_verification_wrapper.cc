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

#include <android-base/logging.h>
#include <android-base/result.h>

#include <limits>

// clang-format off
#include "verified_dex2oat_api.h"
#include "compos_wrappers/verified_dex2oat/verification.h"
// clang-format on

using android::base::Result;

namespace compos {

SecureVerificationContext::SecureVerificationContext(
        AVerifiedDex2Oat_Verifier_ExpectationContext* ctx)
      : ctx_(ctx) {}

SecureVerificationContext::~SecureVerificationContext() {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (api_result.has_value()) {
        (*api_result)->AVerifiedDex2Oat_Verifier_Expectation_destroy(ctx_);
    }
}

Result<std::unique_ptr<SecureVerificationContext>> SecureVerificationContext::Create() {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    AVerifiedDex2Oat_Verifier_ExpectationContext* ctx =
            api->AVerifiedDex2Oat_Verifier_Expectation_create();
    if (ctx == nullptr) {
        return Errorf("Failed to create verification context");
    }
    return std::unique_ptr<SecureVerificationContext>(new SecureVerificationContext(ctx));
}

Result<void> SecureVerificationContext::AddExactMatchRule(std::string_view format_string,
                                                          const std::vector<int>& fds) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    if (fds.size() > std::numeric_limits<unsigned long>::max()) {
        return Errorf("Too many FDs: {}", fds.size());
    }
    auto status =
            api->AVerifiedDex2Oat_Verifier_Expectation_addExactMatchRule(ctx_, format_string.data(),
                                                                         !fds.empty() ? fds.data()
                                                                                      : nullptr,
                                                                         static_cast<unsigned long>(
                                                                                 fds.size()));
    if (status != AVERIFIED_DEX2OAT_VERIFIER_SUCCESS) {
        return Errorf("Failed to add exact match rule for {}: status={}", format_string,
                      static_cast<int>(status));
    }
    return {};
}

Result<void> SecureVerificationContext::AddDisallowedArgumentRule(std::string_view compiler_arg,
                                                                  bool is_prefix) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status =
            api->AVerifiedDex2Oat_Verifier_Expectation_addDisallowedArgumentRule(ctx_,
                                                                                 compiler_arg
                                                                                         .data(),
                                                                                 is_prefix);
    if (status != AVERIFIED_DEX2OAT_VERIFIER_SUCCESS) {
        return Errorf("Failed to add disallowed argument rule for {}: status={}", compiler_arg,
                      static_cast<int>(status));
    }
    return {};
}

Result<void> SecureVerificationContext::AddIgnoredArgumentRule(std::string_view compiler_arg,
                                                               bool is_prefix) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status =
            api->AVerifiedDex2Oat_Verifier_Expectation_addIgnoredArgumentRule(ctx_,
                                                                              compiler_arg.data(),
                                                                              is_prefix);
    if (status != AVERIFIED_DEX2OAT_VERIFIER_SUCCESS) {
        return Errorf("Failed to add ignored argument rule for {}: status={}", compiler_arg,
                      static_cast<int>(status));
    }
    return {};
}

Result<void> SecureVerificationContext::CombineWithPreviousMatchRule(std::string_view compiler_arg,
                                                                     bool is_prefix) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status =
            api->AVerifiedDex2Oat_Verifier_Expectation_combineWithPreviousMatchRule(ctx_,
                                                                                    compiler_arg
                                                                                            .data(),
                                                                                    is_prefix);
    if (status != AVERIFIED_DEX2OAT_VERIFIER_SUCCESS) {
        return Errorf("Failed to combine with previous match rule for {}: status={}", compiler_arg,
                      static_cast<int>(status));
    }
    return {};
}

Result<void> SecureVerificationContext::Verify(std::string_view manifest_path) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status = api->AVerifiedDex2Oat_Verifier_Expectation_verify(ctx_, manifest_path.data());
    if (status != AVERIFIED_DEX2OAT_VERIFIER_SUCCESS) {
        const char* error_msg = api->AVerifiedDex2Oat_Verifier_Expectation_getErrorMessage(ctx_);
        LOG(ERROR) << "SecureVerificationContext::Verify failed: "
                   << (error_msg ? error_msg : "Unknown error");
        return Errorf("Failed to verify manifest {}: {} (status={})", manifest_path,
                      error_msg ? error_msg : "Unknown error", static_cast<int>(status));
    }
    return {};
}

} // namespace compos

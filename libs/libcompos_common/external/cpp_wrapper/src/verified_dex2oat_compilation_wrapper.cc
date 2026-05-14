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

#include <android-base/result.h>

// clang-format off
#include "verified_dex2oat_api.h"
#include "compos_wrappers/verified_dex2oat/compilation.h"
// clang-format on

using android::base::Result;

namespace compos {
void SecureCompilationContext::OnSuccess(const AVerifiedDex2Oat_SuccessData* result_ctx,
                                         void* user_callback) {
    SecureCompilationContextInterface::SuccessMetrics success_metric{};
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return;
    }
    const auto* api = *api_result;
    success_metric.cpu_time_ms = api->AVerifiedDex2Oat_SuccessData_getCpuClockTimeMs(result_ctx);
    success_metric.wall_time_ms = api->AVerifiedDex2Oat_SuccessData_getWallClockTimeMs(result_ctx);
    auto success_cb = static_cast<
            std::function<void(const SecureCompilationContextInterface::SuccessMetrics&)>*>(
            user_callback);
    (*success_cb)(success_metric);
}

void SecureCompilationContext::OnFailure(const AVerifiedDex2Oat_FailureData* result_ctx,
                                         void* user_callback) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return;
    }
    const auto* api = *api_result;
    AVerifiedDex2Oat_FailureReason reason_code =
            api->AVerifiedDex2Oat_FailureData_getReason(result_ctx);
    Dex2OatStatus status = Dex2OatStatus::kUnknown;
    auto signal = api->AVerifiedDex2Oat_FailureData_getSignal(result_ctx);
    auto exit_code = api->AVerifiedDex2Oat_FailureData_getExitCode(result_ctx);
    if (reason_code == AVERIFIED_DEX2OAT_DEX2OAT_FAILED) {
        if (signal != 0) {
            status = Dex2OatStatus::kSignaled;
        } else if (exit_code != -1) {
            status = Dex2OatStatus::kExited;
        } else {
            status = Dex2OatStatus::kUnknown;
        }
    } else if (reason_code == AVERIFIED_DEX2OAT_COMPILATION_SETUP_FAILED) {
        status = Dex2OatStatus::kStartFailed;
    } else if (reason_code == AVERIFIED_DEX2OAT_TIMEOUT) {
        status = Dex2OatStatus::kTimedOut;
    } else if (reason_code == AVERIFIED_DEX2OAT_FAILURE_UNKNOWN) {
        status = Dex2OatStatus::kUnknown;
    }

    SecureCompilationContextInterface::FailureMetrics
            failure_metric{.status = status,
                           .cpu_time_ms =
                                   api->AVerifiedDex2Oat_FailureData_getCpuClockTimeMs(result_ctx),
                           .wall_time_ms =
                                   api->AVerifiedDex2Oat_FailureData_getWallClockTimeMs(result_ctx),
                           .exit_code = exit_code,
                           .signal = signal,
                           .message = api->AVerifiedDex2Oat_FailureData_getMessage(result_ctx)};
    auto failure_cb = static_cast<
            std::function<void(const SecureCompilationContextInterface::FailureMetrics&)>*>(
            user_callback);
    (*failure_cb)(failure_metric);
}

SecureCompilationContext::SecureCompilationContext(
        AVerifiedDex2Oat_CompilationContext* compilation_context)
      : compilation_context_(compilation_context) {}

SecureCompilationContext::~SecureCompilationContext() {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (api_result.has_value()) {
        (*api_result)->AVerifiedDex2Oat_CompilationContext_destroy(compilation_context_);
    }
}

std::string_view SecureCompilationContext::StatusToString(AVerifiedDex2Oat_Status status) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return "API level is too low for secure compilation support.";
    }
    return (*api_result)->AVerifiedDex2Oat_Status_toString(status);
}

Result<std::unique_ptr<SecureCompilationContext>> SecureCompilationContext::Create(
        int timeout_seconds) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    AVerifiedDex2Oat_CompilationContext* compilation_context = nullptr;
    auto result = api->AVerifiedDex2Oat_CompilationContext_create(&compilation_context,
                                                                  /*timeout_seconds=*/
                                                                  timeout_seconds);
    if (result != AVERIFIED_DEX2OAT_SUCCESS || compilation_context == nullptr) {
        return Errorf("Failed to create compilation context: {}", StatusToString(result));
    }
    return std::unique_ptr<SecureCompilationContext>(
            new SecureCompilationContext(compilation_context));
}

Result<void> SecureCompilationContext::AddArg(std::string_view arg, const std::vector<int>& fds) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status =
            api->AVerifiedDex2Oat_CompilationContext_addArg(compilation_context_, arg.data(),
                                                            !fds.empty() ? fds.data() : nullptr,
                                                            !fds.empty() ? fds.size() : 0);
    if (status != AVERIFIED_DEX2OAT_SUCCESS) {
        return Errorf("Failed to add argument arg={}:{}", arg, StatusToString(status));
    }
    return {};
}

Result<void> SecureCompilationContext::StartCompilation(
        std::function<void(const SuccessMetrics&)>* success_user_data,
        std::function<void(const FailureMetrics&)>* failure_user_data, int32_t manifest_fd,
        uint32_t timeout_seconds) {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status =
            api->AVerifiedDex2Oat_start(compilation_context_, SecureCompilationContext::OnSuccess,
                                        success_user_data, SecureCompilationContext::OnFailure,
                                        failure_user_data, manifest_fd, timeout_seconds);

    if (status != AVERIFIED_DEX2OAT_SUCCESS) {
        return Errorf("Failed to start compilation: {}", StatusToString(status));
    }
    return {};
}

Result<void> SecureCompilationContext::Cancel() {
    auto api_result = VerifiedDex2OatApi::GetApi();
    if (!api_result.has_value()) {
        return Errorf("Failed to load VerifiedDex2Oat API: {}", api_result.error().message());
    }
    const auto* api = *api_result;
    auto status = api->AVerifiedDex2Oat_cancel(compilation_context_);
    if (status != AVERIFIED_DEX2OAT_SUCCESS) {
        return Errorf("Failed to cancel compilation: {}", StatusToString(status));
    }
    return {};
}

} // namespace compos

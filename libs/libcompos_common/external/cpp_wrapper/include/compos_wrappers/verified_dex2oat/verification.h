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

#pragma once

#include <android-base/result.h>

#include <memory>
#include <string_view>
#include <vector>

#include "verified_dex2oat/manifest_verification.h"

namespace compos {

class SecureVerificationContextInterface {
public:
    virtual ~SecureVerificationContextInterface() = default;

    virtual android::base::Result<void> AddExactMatchRule(std::string_view format_string,
                                                          const std::vector<int>& fds) = 0;
    virtual android::base::Result<void> AddDisallowedArgumentRule(std::string_view compiler_arg,
                                                                  bool is_prefix) = 0;
    virtual android::base::Result<void> AddIgnoredArgumentRule(std::string_view compiler_arg,
                                                               bool is_prefix) = 0;
    virtual android::base::Result<void> CombineWithPreviousMatchRule(std::string_view compiler_arg,
                                                                     bool is_prefix) = 0;
    virtual android::base::Result<void> Verify(std::string_view manifest_path) = 0;
};

class SecureVerificationContext : public SecureVerificationContextInterface {
public:
    ~SecureVerificationContext() override;

    static android::base::Result<std::unique_ptr<SecureVerificationContext>> Create();

    android::base::Result<void> AddExactMatchRule(std::string_view format_string,
                                                  const std::vector<int>& fds) override;
    android::base::Result<void> AddDisallowedArgumentRule(std::string_view compiler_arg,
                                                          bool is_prefix) override;
    android::base::Result<void> AddIgnoredArgumentRule(std::string_view compiler_arg,
                                                       bool is_prefix) override;
    android::base::Result<void> CombineWithPreviousMatchRule(std::string_view compiler_arg,
                                                             bool is_prefix) override;
    android::base::Result<void> Verify(std::string_view manifest_path) override;

private:
    explicit SecureVerificationContext(AVerifiedDex2Oat_Verifier_ExpectationContext* ctx);
    AVerifiedDex2Oat_Verifier_ExpectationContext* ctx_;
};

} // namespace compos

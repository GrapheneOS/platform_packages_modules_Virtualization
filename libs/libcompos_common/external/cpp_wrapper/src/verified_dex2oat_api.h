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

#ifndef __ANDROID__
#define __INTRODUCED_IN(api_level)
#endif

#include "verified_dex2oat/manifest_verification.h"
#include "verified_dex2oat/verified_dex2oat_compilation.h"

namespace compos {

class SecureCompilationContext;
class SecureVerificationContext;

class VerifiedDex2OatApi {
private:
    static android::base::Result<const VerifiedDex2OatApi*> GetApi();

    friend class SecureCompilationContext;
    friend class SecureVerificationContext;

public:
    VerifiedDex2OatApi(const VerifiedDex2OatApi&) = delete;
    VerifiedDex2OatApi& operator=(const VerifiedDex2OatApi&) = delete;
    VerifiedDex2OatApi(VerifiedDex2OatApi&&) = delete;
    VerifiedDex2OatApi& operator=(VerifiedDex2OatApi&&) = delete;

#define SYMBOL(ReturnType, FunctionName, Args)  \
    typedef ReturnType(*FunctionName##_t) Args; \
    FunctionName##_t _Nullable FunctionName = nullptr;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wnullability-completeness"
#include "verified_dex2oat.symbols"
#pragma clang diagnostic pop
#undef SYMBOL

private:
    VerifiedDex2OatApi() = default;
    static android::base::Result<VerifiedDex2OatApi*> CreateAndLoadOnce();
};

} // namespace compos

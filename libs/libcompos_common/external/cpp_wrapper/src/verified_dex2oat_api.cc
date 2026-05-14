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

#include "verified_dex2oat_api.h"

#include <android-base/no_destructor.h>
#include <dlfcn.h>

#include <mutex>
#include <string>

using android::base::Result;

namespace compos {
namespace {

#ifdef __LP64__
const char* kComposLib = "/apex/com.android.compos/lib64/libcom_android_compos_ffi_c.so";
#else
const char* kComposLib = "/apex/com.android.compos/lib/libcom_android_compos_ffi_c.so";
#endif

} // namespace

Result<const VerifiedDex2OatApi*> VerifiedDex2OatApi::GetApi() {
    static android::base::NoDestructor<Result<VerifiedDex2OatApi*>> compos_api(
            []() { return CreateAndLoadOnce(); }());
    return *compos_api;
}

Result<VerifiedDex2OatApi*> VerifiedDex2OatApi::CreateAndLoadOnce() {
    (void)dlerror(); // clear errors.
    void* handle = dlopen("libcom_android_compos_ffi_c.so", RTLD_LAZY);
    if (!handle) {
        const char* err = dlerror();
        std::string err1 = err ? err : "unknown error";
        handle = dlopen(kComposLib, RTLD_LAZY);
        if (!handle) {
            const char* err2 = dlerror();
            return Errorf("Failed to dlopen libcom_android_compos_ffi_c.so ({}) and {} ({})", err1,
                          kComposLib, err2 ? err2 : "unknown error");
        }
    }

    auto load_symbol = [](auto& target_func, const char* function_name,
                          void* dl_handle) -> Result<void> {
        using FuncPtr = std::remove_reference_t<decltype(target_func)>;
        target_func = reinterpret_cast<FuncPtr>(dlsym(dl_handle, function_name));
        if (!target_func) {
            const char* err = dlerror();
            return Errorf("Failed to load symbol: {} error: {}", function_name,
                          err ? err : "unknown error");
        }
        return {};
    };
    std::unique_ptr<VerifiedDex2OatApi> api(new VerifiedDex2OatApi());

#define SYMBOL(ReturnType, FunctionName, Args)                                                \
    if (auto res = load_symbol(api->FunctionName, #FunctionName, handle); !res.has_value()) { \
        dlclose(handle);                                                                      \
        return res.error();                                                                   \
    }
#include "verified_dex2oat.symbols"
#undef SYMBOL

    return api.release();
}

} // namespace compos

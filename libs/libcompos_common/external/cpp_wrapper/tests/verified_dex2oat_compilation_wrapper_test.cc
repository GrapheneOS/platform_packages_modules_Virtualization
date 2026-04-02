#include <android-base/result.h>
#include <gtest/gtest.h>

#include <functional>
#include <vector>

#include "compos_wrappers/verified_dex2oat/compilation.h"

namespace compos {
namespace {

TEST(VerifiedDex2OatCompilationWrapperTest, BasicFlow) {
    // Verify creating a compilation context works (this also verifies library loading).
    auto context_result = SecureCompilationContext::Create(/*timeout_seconds=*/5);
    ASSERT_TRUE(context_result.ok()) << context_result.error().message();
    auto context = std::move(*context_result);
    ASSERT_NE(context, nullptr);

    // Verify adding some arguments works.
    auto arg_result = context->AddArg("--instruction-set=arm64", {});
    EXPECT_TRUE(arg_result.ok()) << arg_result.error().message();

    std::function<void(const SecureCompilationContextInterface::SuccessMetrics&)> on_success =
            [&](const auto&) {};

    std::function<void(const SecureCompilationContextInterface::FailureMetrics&)> on_failure =
            [&](const auto&) {};

    int manifest_fd = 0; // standard input as a dummy fd

    auto start_result = context->StartCompilation(&on_success, &on_failure, manifest_fd,
                                                  /*timeout_seconds=*/5);
    if (start_result.ok()) {
        // Verify cancellation works.
        auto cancel_result = context->Cancel();
        EXPECT_TRUE(cancel_result.ok());
    }
}

} // namespace
} // namespace compos

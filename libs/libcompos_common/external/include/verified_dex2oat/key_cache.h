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

#include <stddef.h>
#include <stdint.h>
#include <sys/cdefs.h>

#pragma once
__BEGIN_DECLS

/**
 * Status codes for CompOs KeyCache operations.
 */
typedef enum ACompOs_KeyCache_Status : int32_t {
    /** Success. */
    ACOMPOS_KEY_CACHE_STATUS_SUCCESS = 0,
    /** Unable to retrieve public key from pVM. */
    ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY = -1,
    /** Signing the key details failed. */
    ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE = -2,
    /** Unable to start the CompOS pVM. */
    ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_START_VM = -3,
    /** Unable to validate the cached CompOS public key. */
    ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE = -4,
    /** Unable to set a system property. */
    ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY = -5,
    /** General failure. */
    ACOMPOS_KEY_CACHE_STATUS_FAILURE = -255,
    /** Unset status for metrics. */
    ACOMPOS_KEY_CACHE_STATUS_UNSET = -256,
} ACompOs_KeyCache_Status;

/**
 * Types of CompOS key caches.
 */
typedef enum ACompOs_KeyCache_Type : int32_t {
    /**
     * Key cache for verified dex2oat compilation.
     */
    ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT = 0,
} ACompOs_KeyCache_Type;

/**
 * Callback type for verifying signed data.
 *
 * @param user_data Opaque pointer to caller provided context.
 * @param data Pointer to the data that was signed.
 * @param len Length of the data.
 * @param sig Pointer to the signature.
 * @param sig_len Length of the signature.
 * @return
 *   - `ACOMPOS_KEY_CACHE_STATUS_SUCCESS` on success.
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE` if the signature is invalid.
 */
typedef ACompOs_KeyCache_Status (*ACompOs_KeyCache_VerifyCallback)(void* _Nullable user_data,
                                                                   const uint8_t* _Nonnull data,
                                                                   size_t len,
                                                                   const uint8_t* _Nonnull sig,
                                                                   size_t sig_len);

/**
 * Callback type for signing data.
 *
 * @param user_data Opaque pointer to caller provided context.
 * @param data Pointer to the data to be signed.
 * @param len Length of the data.
 * @param out_sig Pointer to a buffer where the signature should be written.
 * @param out_sig_len Pointer to a size_t which initially contains the buffer size,
 *                    and should be updated with the actual signature length.
 * @return
 *   - `ACOMPOS_KEY_CACHE_STATUS_SUCCESS` on success.
 *   - `ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE` if signing fails.
 */
typedef ACompOs_KeyCache_Status (*ACompOs_KeyCache_SignCallback)(void* _Nullable user_data,
                                                                 const uint8_t* _Nonnull data,
                                                                 size_t len,
                                                                 uint8_t* _Nonnull out_sig,
                                                                 size_t* _Nonnull out_sig_len);

/**
 * Metrics for CompOs KeyCache operations in odsign.
 */
typedef struct ACompOs_KeyCache_OdsignMetrics {
    /** Time taken to calculate the environment hash, in milliseconds. */
    int64_t hashing_time_ms;
    /** Time taken to validate the key (including callback execution), in milliseconds. */
    int64_t key_validation_time_ms;
    /** Time taken to retrieve the key, in milliseconds. */
    int64_t key_retrieval_time_ms;
    /** Total time taken to regenerate the key cache, in milliseconds. */
    int64_t key_regeneration_time_ms;
    /** Status of the key cache validation operation. */
    ACompOs_KeyCache_Status key_validation_status;
    /** Status of the key cache regeneration operation. */
    ACompOs_KeyCache_Status key_regeneration_status;
} ACompOs_KeyCache_OdsignMetrics;

/**
 * Validates a CompOS compilation key cache of the specified type.
 *
 * This function reads the cached compos public key, and verifies that it is still valid for
 * the current system environment. Then the verify_cb is called to ensure that the key has not been
 * tampered with.
 *
 * @param type The type of key cache to validate.
 * @param verify_cb Callback to verify the signature of the cached compos public key.
 * @param user_data Opaque pointer for caller-defined context (e.g., a `SigningKey` object).
 *                  This pointer is passed back to `verify_cb` when it's invoked.
 * @param out_metrics Optional pointer to an ACompOs_KeyCache_OdsignMetrics structure
 *                  to store metrics.
 * @return
 *   - `ACOMPOS_KEY_CACHE_STATUS_SUCCESS` if validation is successful.
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE` if the cache cannot be verified for
 * any reason (change in environment, invalid signature, cache does not exist, etc.)
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY` if updating the system property
 * fails.
 *   - `ACOMPOS_KEY_CACHE_STATUS_FAILURE` if the cache proto cannot be parsed, json serializing
 * fails or if a general system error occurred.
 */
ACompOs_KeyCache_Status ACompOs_KeyCache_validate(
        ACompOs_KeyCache_Type type, ACompOs_KeyCache_VerifyCallback _Nonnull verify_cb,
        void* _Nullable user_data, ACompOs_KeyCache_OdsignMetrics* _Nullable out_metrics);

/**
 * Regenerates the CompOS compilation key cache by starting the pVM and retrieving a new key.
 *
 * This function calculates the current environment hash, retrieves a new public key from the pVM,
 * invokes the provided callback to sign the cached public key, and saves it to disk.
 *
 * @param type The type of key cache to regenerate.
 * @param sign_cb Callback to sign the cached public key.
 * @param user_data Opaque pointer for caller-defined context (e.g., a `SigningKey` object).
 *                  This pointer is passed back to `sign_cb` when it's invoked.
 * @param out_metrics Optional pointer to an ACompOs_KeyCache_OdsignMetrics structure
 *                  to store metrics.
 * @return
 *   - `ACOMPOS_KEY_CACHE_STATUS_SUCCESS` on success.
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_START_VM` if the CompOS pVM could not be started.
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY` if the public key could not be
 *     retrieved from the pVM.
 *   - `ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE` if signing the cache failed (callback error).
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY` if updating the system property
 *     fails.
 *   - `ACOMPOS_KEY_CACHE_STATUS_FAILURE` if creating directories, writing the file, or a system
 *     error occurred.
 */
ACompOs_KeyCache_Status ACompOs_KeyCache_regenerate(
        ACompOs_KeyCache_Type type, ACompOs_KeyCache_SignCallback _Nonnull sign_cb,
        void* _Nullable user_data, ACompOs_KeyCache_OdsignMetrics* _Nullable out_metrics);

/**
 * Deletes the CompOS compilation key cache.
 *
 * @return
 *   - `ACOMPOS_KEY_CACHE_STATUS_SUCCESS` on success, or if the cache file did not exist.
 *   - `ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY` if updating the system
 *     property fails.
 *   - `ACOMPOS_KEY_CACHE_STATUS_FAILURE` if the system fails to delete the file.
 */
ACompOs_KeyCache_Status ACompOs_KeyCache_delete(ACompOs_KeyCache_Type type);

__END_DECLS

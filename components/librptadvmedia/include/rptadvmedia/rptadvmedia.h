/** @file
 * @brief Off-thread file and speech preparation with installed ABI 3 providers.
 *
 * No operation belongs on an audio callback. The loader retains this library,
 * both providers and the reaper callbacks until every call and handle finishes.
 * A successful create returns one owner. Independent opens may run concurrently.
 * Quiesce opens before destroying the owner. Each open stream keeps its provider
 * context alive until close, even after the owner has been destroyed.
 *
 * Calls borrow properly aligned input structures and strings only for their
 * duration. Non-null provider tables must back at least their size/version
 * prefix and all bytes claimed by struct_size. Non-null output slots must be
 * writable, exclusive and empty. Each successful open transfers one stream,
 * including when cancellation races success. Recheck cancellation before
 * consuming audio. Give each stream one caller at a time, including close.
 * All callbacks must obey their provider contracts and must never unwind.
 *
 * Status codes are the existing rptadv_media_status values plus
 * RPTADV_MEDIA_INCOMPATIBLE_ADAPTER. A failed create or open returns no handle.
 */
#ifndef RPTADV_MEDIA_H
#define RPTADV_MEDIA_H

#include <rpt_advanced/file/rptadv_file_adapter.h>
#include <rpt_advanced/speech/rptadv_speech_adapter.h>

#ifdef __cplusplus
extern "C" {
#endif

/** @brief Major version of the preparation interface. */
#define RPTADV_MEDIA_PREPARER_ABI_VERSION 1U
/** @brief Provider table or returned context violates the adapter contract. */
#define RPTADV_MEDIA_INCOMPATIBLE_ADAPTER (-8)

/** @brief Literal executable paths and the shared child-process policy. */
struct rptadv_media_programs {
    uint32_t struct_size;         /**< Complete readable settings size. */
    uint32_t timeout_ms;          /**< Nonzero deadline for each process. */
    const uint8_t *file;          /**< File decoder path, native bytes without NUL. */
    size_t file_len;              /**< Number of readable decoder path bytes. */
    const uint8_t *speech;        /**< Speech worker path, native bytes without NUL. */
    size_t speech_len;            /**< Number of readable speech path bytes. */
    void (*reaper_acquire)(void); /**< Optional host exclusion before spawn. */
    void (*reaper_release)(void); /**< Paired restoration after reap or failure. */
};

/** @brief Check size, version, capability and every entry before first use. */
struct rptadv_media_descriptor {
    uint32_t struct_size; /**< Complete readable size in bytes. */
    uint32_t abi_version; /**< RPTADV_MEDIA_PREPARER_ABI_VERSION. */
    uint8_t capability[16];  /**< Exact NUL-padded name rptadv.media. */
    /** @brief Validate both providers and open independent contexts or roll back. */
    int32_t (*create)(const struct rptadv_file_descriptor *file,
                      const struct rptadv_speech_descriptor *speech,
                      const struct rptadv_media_programs *programs, void **owner);
    /** @brief Release a quiescent owner once. Null is harmless. */
    void (*destroy)(void *owner);
    /** @brief Open a NUL-terminated native file path with borrowed cancellation. */
    int32_t (*open_file)(const void *owner, const char *path,
                         const struct rptadv_media_cancellation *cancel, void **stream);
    /** @brief Open a literal speech request with borrowed cancellation. */
    int32_t (*open_speech)(const void *owner, const struct rptadv_media_speech_request *request,
                           const struct rptadv_media_cancellation *cancel, void **stream);
    /** @brief Advance once and return a validated event at the provider rate.
     * Supply a nonempty aligned buffer of capacity floats and a separate result.
     * Only successful SAMPLES makes output readable. FORMAT_READY precedes PCM.
     * The provider must initialize the entire sample count it reports.
     */
    int32_t (*step_stream)(void *stream, const struct rptadv_media_cancellation *cancel,
                           float *output, size_t capacity, struct rptadv_media_step *result);
    /** @brief Close one stream exactly once. Null is harmless. */
    void (*close_stream)(void *stream);
};

/** @brief Borrow the immutable v1 descriptor until library unload. */
const struct rptadv_media_descriptor *rptadv_media_descriptor_v1(void);

/** @brief Open an authorized, read-only regular file on a preparation worker.
 *
 * Keep fd open through this call. The caller owns fd and may close it on
 * return. The provider's duplicate shares its offset, so avoid reads or seeks
 * on the same open file description until the stream closes. Use the v1 table
 * to step and close a successful stream.
 *
 * @return RPTADV_MEDIA_INCOMPATIBLE_ADAPTER when the selected File provider
 * lacks the operation or the callbacks belong to different libraries.
 * Failure leaves no stream and never retries by pathname.
 */
int32_t rptadv_media_open_readonly_fd_v1(
    const void *owner, int fd, const struct rptadv_media_cancellation *cancel,
    void **stream);

#ifdef __cplusplus
}
#endif
#endif

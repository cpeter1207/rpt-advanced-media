/** @file
 * @brief Fluent v1 catalogs for control-plane use without audio providers.
 *
 * Capture once per host start or module load. A successful prepare returns an
 * immutable catalog for one configuration generation. Each catalog outlives its
 * input buffers and may outlive its snapshot. Each successful handle transfer
 * needs one matching release or destroy after all users have quiesced. Keep
 * this DSO loaded until then. Null destruction is harmless. All operations
 * belong off the audio callback and may allocate. Only capture reads files.
 *
 * All text is length-delimited UTF-8. Nonempty input spans must cover readable
 * data in a single allocation. All arrays/slots are aligned, inputs borrowed
 * for the call, outputs exclusive and writable. Callers must supply a live
 * handle of the correct type. Failures transfer no handles or rendered data.
 */
#ifndef RPTADV_MEDIA_CATALOG_H
#define RPTADV_MEDIA_CATALOG_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/** @brief Major version of the independent catalog table. */
#define RPTADV_MEDIA_CATALOG_ABI_VERSION 1U

/** @brief Result of a synchronous catalog call. */
enum rptadv_catalog_status {
    RPTADV_CATALOG_OK = 0,              /**< Operation succeeded. */
    RPTADV_CATALOG_INVALID_REQUEST = -1, /**< Invalid span, handle, key or argument. */
    RPTADV_CATALOG_INVALID_ENGLISH = -2, /**< Missing, unusable or incomplete baseline. */
    RPTADV_CATALOG_INVALID_MESSAGE = -3, /**< No valid rendering for a required form. */
    RPTADV_CATALOG_TOO_LONG = -4        /**< A rendered form exceeded its bound. */
};

/** @brief One string without a terminating NUL. */
struct rptadv_catalog_text {
    const uint8_t *data; /**< Null only for zero length. */
    size_t len;          /**< Byte count. */
};

/** @brief Independent per-audience text. */
struct rptadv_catalog_forms {
    struct rptadv_catalog_text text;  /**< Display. */
    struct rptadv_catalog_text tts;   /**< Synthesized speech. */
    struct rptadv_catalog_text morse; /**< Morse. */
};

/** @brief Active argument payload. */
enum rptadv_catalog_kind {
    RPTADV_CATALOG_FORMS = 1, /**< Independent UTF-8 strings, never parsed as templates. */
    RPTADV_CATALOG_NUMBER = 2 /**< Finite Fluent number with native plural selection. */
};

/** @brief One named argument. Zero-initialize the unused payload. */
struct rptadv_catalog_argument {
    struct rptadv_catalog_text name;   /**< Unique argument identifier. */
    uint32_t kind;                     /**< One rptadv_catalog_kind. */
    double number;                     /**< Numeric payload. */
    struct rptadv_catalog_forms forms; /**< Text payload. */
};

/** @brief Inspect an already prepared generation. */
struct rptadv_catalog_info {
    size_t warning_count;       /**< Number of optional translation diagnostics. */
    uint32_t speech_is_english; /**< One when speech uses an English locale, else zero. */
};

/** @brief Copy the forms synchronously. The callback must never unwind.
 * All three spans expire on return. Do not destroy a handle from its callback.
 */
typedef void (*rptadv_catalog_sink)(void *context, struct rptadv_catalog_forms forms);

/** @brief Check size, version, capability and all eight functions before use. */
struct rptadv_media_catalog_descriptor {
    uint32_t struct_size;   /**< Readable size in bytes. */
    uint32_t abi_version;   /**< RPTADV_MEDIA_CATALOG_ABI_VERSION. */
    uint8_t capability[16]; /**< Exact NUL-padded name rptadv.catalog. */
    /** @brief Snapshot installed v1 files and admin layers. Validation occurs at prepare. */
    int32_t (*capture)(void **sources);
    /** @brief Release one snapshot obtained from capture. */
    void (*release)(void *sources);
    /** @brief Validate packaged en-US independently, then apply the selected locale and overrides. */
    int32_t (*prepare)(const void *sources, struct rptadv_catalog_text locale, void **catalog);
    /** @brief Validate candidate bytes without consulting installed files.
     * A null, zero-length translation denotes an absent optional locale.
     */
    int32_t (*from_sources)(struct rptadv_catalog_text locale, struct rptadv_catalog_text english,
                            struct rptadv_catalog_text translation, void **catalog);
    /** @brief Release one catalog from prepare or from_sources. */
    void (*destroy)(void *catalog);
    /** @brief Report the active speech language and number of translation diagnostics. */
    int32_t (*inspect)(const void *catalog, struct rptadv_catalog_info *info);
    /** @brief Borrow one zero-based diagnostic until catalog destruction. */
    int32_t (*warning)(const void *catalog, size_t index, struct rptadv_catalog_text *text);
    /** @brief Render one caller-approved ID with its resolved arguments.
     * Arguments may be null for count zero. Calls sink exactly once on success.
     * Per-form fallback and the existing 127-byte fragment bounds apply.
     */
    int32_t (*format)(const void *catalog, struct rptadv_catalog_text id,
                      const struct rptadv_catalog_argument *arguments, size_t count,
                      rptadv_catalog_sink sink, void *context);
    /** @brief Join previously bounded inputs with up to 127 literal bytes per form.
     * Only incoming-text, duration-join, repeater-timed-out and scheduled-link-change
     * are eligible. The caller supplies the original form arguments and selectors,
     * including the spelled source in incoming-text speech. A scheduled target
     * remains limited to 127 bytes per form. No numeric budget is accepted.
     */
    int32_t (*format_bounded_attributes)(const void *catalog, struct rptadv_catalog_text id,
                                         const struct rptadv_catalog_argument *arguments,
                                         size_t count, rptadv_catalog_sink sink, void *context);
};

/** @brief Borrow the immutable table while librptadvmedia.so.1 is loaded. */
const struct rptadv_media_catalog_descriptor *rptadv_media_catalog_descriptor_v1(void);

#ifdef __cplusplus
}
#endif
#endif

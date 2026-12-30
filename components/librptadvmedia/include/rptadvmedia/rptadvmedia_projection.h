/** @file
 * @brief Link caller-resolved Fluent declarations and compile text off audio.
 *
 * Use both the catalog and projection tables from the same library instance.
 * The catalog header's borrowing, allocation, status and quiescence rules
 * apply. Text and array lengths count bytes and elements respectively. An
 * input pointer may be null for an empty span. Callbacks are synchronous,
 * borrow their arguments only until return and must never unwind. Keep the
 * library loaded until every call and handle has finished.
 */
#ifndef RPTADV_MEDIA_PROJECTION_H
#define RPTADV_MEDIA_PROJECTION_H

#include "rptadvmedia_catalog.h"

#ifdef __cplusplus
extern "C" {
#endif

/** @brief Version of the independent projection descriptor. */
#define RPTADV_MEDIA_PROJECTION_ABI_VERSION 1U

/** @brief Type of an authorized, caller-supplied value identity. */
enum rptadv_projection_source {
    RPTADV_PROJECTION_STANDARD = 1, /**< Public standard argument, e.g. time. */
    RPTADV_PROJECTION_NUMBER = 2    /**< Opaque namespaced identity of a numeric reading. */
};

/** @brief Which declaration supplies a variable to a fallback candidate. */
enum rptadv_projection_scope {
    RPTADV_PROJECTION_CURRENT = 0,   /**< Effective declaration. */
    RPTADV_PROJECTION_FALLBACK = 1,  /**< Lower installed form. */
    RPTADV_PROJECTION_INHERITED = 2  /**< Lower authored declaration. */
};

/** @brief One flat alias. The caller resolves actual values for each attempt. */
struct rptadv_projection_binding {
    struct rptadv_catalog_text name;     /**< Argument identifier. */
    uint32_t kind;                       /**< One rptadv_projection_source. */
    struct rptadv_catalog_text identity; /**< Fixed standard name or nonempty opaque key. */
};

/** @brief Unique aliases declared in one scope. */
struct rptadv_projection_bindings {
    const struct rptadv_projection_binding *data; /**< Borrowed bindings. */
    size_t count;                                /**< Number of bindings. */
};

/** @brief One locale and audience pair in a resolved message. */
struct rptadv_projection_form {
    struct rptadv_catalog_text locale;    /**< Language identifier. */
    struct rptadv_catalog_text attribute; /**< text, tts or morse. */
    const void *pattern;                  /**< Live handle from parse. */
};

/** @brief A named message after field inheritance has been decided by the host. */
struct rptadv_projection_message {
    struct rptadv_catalog_text id;              /**< Unique message identifier. */
    const struct rptadv_projection_form *forms; /**< Unique locale and audience pairs. */
    size_t count;                               /**< Number of forms. */
    struct rptadv_projection_bindings aliases;  /**< Authorized source identities. */
};

/** @brief One scope of resolved message declarations. */
struct rptadv_projection_messages {
    const struct rptadv_projection_message *data; /**< Borrowed messages. */
    size_t count;                                /**< Number of messages. */
};

/** @brief Complete linking inputs, including the station's selected language. */
struct rptadv_projection_input {
    struct rptadv_projection_messages current;   /**< Effective declarations. */
    struct rptadv_projection_messages inherited; /**< Lower authored declarations. */
    const struct rptadv_catalog_text *media;     /**< IDs replaced by non-text definitions. */
    size_t media_count;                          /**< Number of removed IDs. */
    struct rptadv_catalog_text locale;           /**< Required language for authored forms. */
};

/** @brief One top-level composition part in source order.
 * For a reference, name identifies the referenced definition and pattern is null.
 * For inline text, name is empty and pattern is borrowed only during this call.
 * The sink may call compile on the borrowed pattern. Never release it.
 */
typedef void (*rptadv_projection_part_sink)(void *context, struct rptadv_catalog_text name,
                                           const void *pattern);

/** @brief Copy generation metadata or the binding maps of one compiled fragment.
 * All functions are required for catalog inspection. Only binding is required
 * for a fragment. The binding ID is empty for a fragment.
 */
struct rptadv_projection_visitor {
    void *context; /**< Host-owned state. */
    /** @brief Complete public message with all three English forms. */
    void (*named)(void *context, struct rptadv_catalog_text id);
    /** @brief One required argument with its declaration scope. */
    void (*binding)(void *context, struct rptadv_catalog_text id, uint32_t scope,
                    struct rptadv_projection_binding source);
    /** @brief One rejected optional form. The last flag identifies inherited replacement. */
    void (*rejected)(void *context, struct rptadv_catalog_text id,
                     struct rptadv_catalog_text locale, struct rptadv_catalog_text attribute,
                     uint32_t inherited);
    /** @brief Optional notice for an explicitly empty catalog binding map. */
    void (*empty)(void *context, struct rptadv_catalog_text id, uint32_t scope);
};

/** @brief Resolved values from the current or inherited declaration scope. */
struct rptadv_projection_arguments {
    const struct rptadv_catalog_argument *data; /**< Typed arguments. */
    size_t count;                               /**< Number of arguments. */
};

/** @brief A missing reading replaces the segment only if Fluent actually uses it. */
struct rptadv_projection_unavailable {
    struct rptadv_catalog_text name;  /**< Argument identifier. */
    struct rptadv_catalog_text label; /**< Localized display label. */
};

/** @brief Render one segment or perform static validation with caller-supplied sample arguments.
 * Set either a nonempty id or a fragment. Validation uses only current arguments.
 */
struct rptadv_projection_request {
    struct rptadv_catalog_text id;                          /**< Approved named message. */
    const void *fragment;                                  /**< Live compiled text in this catalog. */
    uint32_t spoken;                                       /**< One to require playable fragment Morse, else zero. */
    uint32_t validate;                                     /**< One for validation, zero for playback preparation. */
    struct rptadv_projection_arguments current;            /**< Current arguments. */
    struct rptadv_projection_arguments inherited;          /**< Lower authored arguments. */
    const struct rptadv_projection_unavailable *missing;   /**< Unavailable inherited readings. */
    size_t missing_count;                                  /**< Number of unavailable readings. */
};

/** @brief Validate size, version, exact capability and eight operations before use. */
struct rptadv_media_projection_descriptor {
    uint32_t struct_size;   /**< Readable table size. */
    uint32_t abi_version;   /**< RPTADV_MEDIA_PROJECTION_ABI_VERSION. */
    uint8_t capability[16]; /**< Exact NUL-padded name rptadv.project. */
    /** @brief Parse a single pattern without resolving any values. */
    int32_t (*parse)(struct rptadv_catalog_text source, void **pattern);
    /** @brief Return one owned parse handle after its last use. Null is harmless. */
    void (*release_pattern)(void *pattern);
    /** @brief Visit composition parts. No callbacks on a syntax failure. */
    int32_t (*parts)(const void *pattern, rptadv_projection_part_sink sink, void *context);
    /** @brief Consume an exclusively owned, unprojected candidate from catalog v1.
     * The slot receives the projected catalog on success, null on failure.
     * Never pass an active generation. Destroy the returned handle with
     * catalog v1 after its readers finish. Patterns may be released immediately.
     */
    int32_t (*project)(void **catalog, const struct rptadv_projection_input *input);
    /** @brief Inspect a projected catalog or one of its fragments. Pass null for the whole catalog. */
    int32_t (*inspect)(const void *catalog, const void *fragment,
                       const struct rptadv_projection_visitor *visitor);
    /** @brief Compile one parsed pattern in this generation and report static Morse eligibility. */
    int32_t (*compile)(const void *catalog, const void *pattern,
                       struct rptadv_projection_bindings aliases, uint32_t *morse, void **fragment);
    /** @brief Return one compiled fragment exactly once after use. Null is harmless. */
    void (*release_fragment)(void *fragment);
    /** @brief Render via one synchronous sink call on success.
     * Installed names work before projection. A fragment requires its owning generation.
     */
    int32_t (*render)(const void *catalog, const struct rptadv_projection_request *request,
                      rptadv_catalog_sink sink, void *context);
    /** @brief Compare compiled definitions, never transferring generation authority.
     * Returns one for equivalent live definitions and zero for different or null inputs.
     */
    uint32_t (*fragment_eq)(const void *left, const void *right);
    /** @brief Visit static speech cues synchronously. Spans are borrowed until return.
     * Select by message ID or by a fragment of this generation. An empty ID and
     * null fragment select the clock cues. Supply one non-null sink.
     */
    int32_t (*warmup)(const void *catalog, struct rptadv_catalog_text id, const void *fragment,
                      void (*sink)(void *context, struct rptadv_catalog_text cue), void *context);
    /** @brief Copy a live pattern, including a borrowed inline part, without reparsing.
     * Release the returned owned pattern once with release_pattern.
     */
    int32_t (*clone_pattern)(const void *borrowed, void **out);
    /** @brief Return one for equivalent live patterns, zero for different or null inputs. */
    uint32_t (*pattern_eq)(const void *left, const void *right);
};

/** @brief Borrow the immutable projection descriptor until library unload. */
const struct rptadv_media_projection_descriptor *rptadv_media_projection_descriptor_v1(void);

#ifdef __cplusplus
}
#endif
#endif

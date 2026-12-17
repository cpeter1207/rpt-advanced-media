/* SPDX-License-Identifier: GPL-2.0-or-later */
#ifndef RPTADV_AUDIO_CROSSPOINT_V1_H
#define RPTADV_AUDIO_CROSSPOINT_V1_H
#include <stddef.h>
#include <stdint.h>

struct rptadv_audio_crosspoint_plan;
enum {
    RPTADV_AUDIO_COS = 1,
    RPTADV_AUDIO_CTCSS = 2,
    RPTADV_AUDIO_VAD = 4,
    RPTADV_AUDIO_PTT = 8
};

/* An immutable route table. Each source row refers only to the current block.
 * NULL samples mean absent audio; signaling is independent. A host filters
 * by endpoint identity and generation before presenting a row. The provider
 * does not hold audio or PTT state after render returns.
 */
struct rptadv_audio_crosspoint_source_v1 {
    const float *samples;
    size_t frames;
    uint8_t signals;
};

/* All offsets/sources are borrowed for prepare only, start at zero, and
 * are strictly bounded by the declared array lengths. Render borrows all
 * rows just for this call. Nonempty slices must be aligned, finite in size,
 * valid for access, and output memory must not alias input memory. PTT output
 * is an already-authorized demand; raw levels are never used to key.
 * source_signals, when non-NULL, has one byte per source; unrouted rows
 * are cleared. On bad routes or frame counts render clears valid outputs.
 * Prepare/drop are control-side. Render does not allocate or lock.
 */
struct rptadv_audio_crosspoint_v1_functions {
    size_t size;
    struct rptadv_audio_crosspoint_plan *(*prepare)(
        size_t source_count, const size_t *offsets, size_t offset_count,
        const size_t *routes, size_t route_count);
    int32_t (*render)(
        const struct rptadv_audio_crosspoint_plan *plan, size_t sink,
        const struct rptadv_audio_crosspoint_source_v1 *sources, size_t source_count,
        float *output, size_t output_frames, uint8_t *source_signals, uint8_t *ptt);
    void (*drop_plan)(struct rptadv_audio_crosspoint_plan *plan);
    /* Keep the exact already-mixed program minus this sink’s exclusion. */
    int32_t (*mix_minus)(const float *program, const float *exclusion,
                         float *output, size_t frames);
};

const struct rptadv_audio_crosspoint_v1_functions *rptadv_audio_crosspoint_v1(void);
#endif

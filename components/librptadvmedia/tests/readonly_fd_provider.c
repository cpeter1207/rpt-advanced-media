/* SPDX-License-Identifier: GPL-2.0-or-later */
/** @file One-stream ABI 3 provider for the facade's optional FD entry point. */
#include <rptadvmedia/rptadvmedia.h>
#include <fcntl.h>
#include <unistd.h>

enum state { CREATED, OPEN, FORMAT, SAMPLES, FINISHED, CLOSED, RETIRED };
static enum state phase;
static struct playback {
    enum state state;
    float sample;
} clip;
uint32_t rptadv_test_retired;

static int32_t create(const struct rptadv_media_config *config, void **out)
{
    *out = NULL;
    if (config->abi_version != RPTADV_MEDIA_ABI_VERSION)
        return RPTADV_MEDIA_INVALID_REQUEST;
    phase = CREATED;
    *out = &phase;
    return RPTADV_MEDIA_OK;
}

static void destroy(void *owner)
{
    enum state *state = owner;
    rptadv_test_retired = state == &phase && *state == CLOSED;
    if (state == &phase)
        *state = RETIRED;
}

static int32_t refuse_path(const void *owner, const char *path,
                           const struct rptadv_media_cancellation *cancel, void **out)
{
    (void)owner;
    (void)path;
    (void)cancel;
    *out = NULL;
    return RPTADV_MEDIA_INVALID_REQUEST;
}

/* The alpha36 SDK predates this additive operation. Use the v1 signature from
 * the File adapter's read_only_fd.c probe. Consume exactly one native float. */
int32_t rptadv_file_adapter_open_readonly_fd_v1(
    const void *owner, int fd, const struct rptadv_media_cancellation *cancel, void **out)
{
    *out = NULL;
    if (owner != &phase || phase != CREATED || (fcntl(fd, F_GETFL) & O_ACCMODE) != O_RDONLY)
        return RPTADV_MEDIA_INVALID_REQUEST;
    if (cancel->is_cancelled(cancel->context))
        return RPTADV_MEDIA_CANCELLED;
    if (read(fd, &clip.sample, sizeof(clip.sample)) != (ssize_t)sizeof(clip.sample))
        return RPTADV_MEDIA_IO;
    phase = OPEN;
    clip.state = OPEN;
    *out = &clip;
    return RPTADV_MEDIA_OK;
}

static int32_t step(void *stream, const struct rptadv_media_cancellation *cancel,
                    float *output, size_t capacity, struct rptadv_media_step *event)
{
    struct playback *current = stream;
    *event = (struct rptadv_media_step){0};
    if (current != &clip || !capacity)
        return RPTADV_MEDIA_INVALID_REQUEST;
    if (cancel->is_cancelled(cancel->context))
        return RPTADV_MEDIA_CANCELLED;
    switch (current->state) {
    case OPEN:
        current->state = FORMAT;
        event->kind = RPTADV_MEDIA_STEP_FORMAT_READY;
        event->sample_rate_hz = 22050;
        break;
    case FORMAT:
        current->state = SAMPLES;
        event->kind = RPTADV_MEDIA_STEP_SAMPLES;
        event->samples = 1;
        output[0] = current->sample;
        break;
    case SAMPLES:
        current->state = FINISHED;
        event->kind = RPTADV_MEDIA_STEP_EOF;
        break;
    default:
        return RPTADV_MEDIA_INVALID_REQUEST;
    }
    return RPTADV_MEDIA_OK;
}

static void close_stream(void *stream)
{
    struct playback *current = stream;
    if (current == &clip) {
        phase = current->state == FINISHED ? CLOSED : RETIRED;
        current->state = CLOSED;
    } else {
        phase = RETIRED;
    }
}

const struct rptadv_file_descriptor rptadv_test_file = {
    sizeof(struct rptadv_file_descriptor), RPTADV_MEDIA_ABI_VERSION, RPTADV_FILE_CAPABILITY,
    create, destroy, refuse_path, step, close_stream
};

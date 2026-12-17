/* SPDX-License-Identifier: GPL-2.0-or-later */
#include "rptadv_audio_crosspoint_v1.h"
#include <assert.h>
#include <dlfcn.h>
#include <math.h>
#include <stdint.h>


static void optional_and_invalid_boundary_cases(
    const struct rptadv_audio_crosspoint_v1_functions *api,
    struct rptadv_audio_crosspoint_plan *plan) {
    const size_t offsets[] = {0, 3, 4};
    const size_t first_bad[] = {1, 4};
    const size_t descending[] = {0, 4, 3, 4};
    const size_t routes[] = {1, 0, 2, 2};
    const size_t empty[] = {0, 0};
    assert(!api->prepare(3, offsets, 0, routes, 4));
    assert(!api->prepare(3, NULL, 3, routes, 4));
    assert(!api->prepare(3, offsets, 3, NULL, 4));
    assert(!api->prepare(3, first_bad, 2, routes, 4));
    assert(!api->prepare(3, descending, 4, routes, 4));
    struct rptadv_audio_crosspoint_plan *quiet = api->prepare(0, empty, 2, NULL, 0);
    assert(quiet);
    float pcm = 0.5f, output = -1;
    uint8_t ptt = 255, signals[3] = {255, 255, 255};
    assert(api->render(quiet, 0, NULL, 0, &output, 1, NULL, &ptt) == 0);
    assert(output == 0 && ptt == 0);
    api->drop_plan(quiet);
    api->drop_plan(NULL);

    struct rptadv_audio_crosspoint_source_v1 source[] = {
        {&pcm, 0, RPTADV_AUDIO_COS},
        {NULL, 0, RPTADV_AUDIO_CTCSS},
        {NULL, 0, RPTADV_AUDIO_VAD},
    };
    assert(api->render(plan, 0, source, 3, NULL, 0, NULL, NULL) == 0);
    assert(api->render(plan, 0, source, 3, NULL, 1, signals, &ptt) == -1);
    assert(api->render(NULL, 0, source, 3, &output, 1, signals, &ptt) == -1);
    assert(api->render(plan, 2, source, 3, &output, 1, signals, &ptt) == -1);
    assert(api->render(plan, 0, NULL, 3, &output, 1, signals, &ptt) == -1);
    source[0].signals |= 0x80;
    assert(api->render(plan, 0, source, 3, &output, 1, signals, &ptt) == -1);
    assert(output == 0 && ptt == 0 && signals[0] == 0);

    assert(api->mix_minus(NULL, NULL, NULL, 0) == 0);
    assert(api->mix_minus(&pcm, &pcm, NULL, 1) == -1);
    assert(api->mix_minus(NULL, &pcm, &output, 1) == -1);
    assert(output == 0);
}

int main(int argc, char **argv) {
    assert(argc == 2);
    void *lib = dlopen(argv[1], RTLD_LOCAL | RTLD_NOW);
    assert(lib);
    const struct rptadv_audio_crosspoint_v1_functions *(*entry)(void) =
        dlsym(lib, "rptadv_audio_crosspoint_v1");
    assert(entry);
    const struct rptadv_audio_crosspoint_v1_functions *api = entry();
    assert(api->size >= sizeof(*api));
    const size_t offsets[] = {0, 3, 4};
    const size_t routes[] = {1, 0, 2, 2};
    struct rptadv_audio_crosspoint_plan *plan = api->prepare(3, offsets, 3, routes, 4);
    assert(plan);
    const size_t invalid_offsets[] = {0, 4, 3};
    const size_t duplicate_routes[] = {0, 0, 2, 2};
    assert(!api->prepare(3, invalid_offsets, 3, routes, 4));
    assert(!api->prepare(3, offsets, 3, duplicate_routes, 4));
    const float a[] = {1.0e20f, 0.25f}, b[] = {-1.0e20f, 0.5f}, c[] = {3.0f, -0.25f};
    struct rptadv_audio_crosspoint_source_v1 in[] = {
        {a, 2, RPTADV_AUDIO_COS},
        {b, 2, RPTADV_AUDIO_CTCSS},
        {c, 2, RPTADV_AUDIO_VAD | RPTADV_AUDIO_PTT},
    };
    float out[] = {-1, -1};
    uint8_t levels[] = {255, 255, 255}, ptt = 255;
    assert(api->render(plan, 0, in, 3, out, 2, levels, &ptt) == 0);
    assert(out[0] == 3.0f && out[1] == 0.5f && ptt == 1);
    assert(levels[0] == RPTADV_AUDIO_COS && levels[1] == RPTADV_AUDIO_CTCSS);
    assert(levels[2] == (RPTADV_AUDIO_VAD | RPTADV_AUDIO_PTT));
    assert(api->render(plan, 1, in, 3, out, 2, levels, &ptt) == 0);
    assert(out[0] == 3.0f && out[1] == -0.25f);
    assert(levels[0] == 0 && levels[1] == 0 && ptt == 1);
    in[2] = (struct rptadv_audio_crosspoint_source_v1){0};
    assert(api->render(plan, 0, in, 3, out, 2, levels, &ptt) == 0);
    assert(ptt == 0 && levels[2] == 0);
    in[1].frames = 1;
    assert(api->render(plan, 0, in, 3, out, 2, levels, &ptt) == -1);
    assert(out[0] == 0 && out[1] == 0 && ptt == 0);
    assert(levels[0] == 0 && levels[1] == 0 && levels[2] == 0);
    const float shared[] = {-0.0f, 0.5f, -0.75f};
    const float excluded[] = {0.0f, 0.25f, -0.75f};
    float result[3];
    assert(api->mix_minus(shared, excluded, result, 3) == 0);
    assert(signbit(result[0]) && result[1] == 0.25f && result[2] == 0.0f);
    assert(api->mix_minus(shared, NULL, result, 3) == -1);
    assert(result[0] == 0.0f && result[1] == 0.0f && result[2] == 0.0f);
    optional_and_invalid_boundary_cases(api, plan);
    api->drop_plan(plan);
    assert(dlclose(lib) == 0);
}

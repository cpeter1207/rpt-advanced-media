/* SPDX-License-Identifier: GPL-2.0-or-later */
/** @file Validate the language pack through the installed catalog ABI alone. */
#include <rptadvmedia/rptadvmedia_catalog.h>
#include <rptadvmedia/rptadvmedia_projection.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define TEXT(s) ((struct rptadv_catalog_text){(const uint8_t *)(s), sizeof(s) - 1})

static int compatible(const struct rptadv_media_catalog_descriptor *api)
{
    return api && api->struct_size >= sizeof(*api) &&
           api->abi_version == RPTADV_MEDIA_CATALOG_ABI_VERSION &&
           !memcmp(api->capability, "rptadv.catalog\0", sizeof(api->capability)) &&
           api->capture && api->release && api->prepare && api->from_sources &&
           api->destroy && api->inspect && api->warning && api->format &&
           api->format_bounded_attributes;
}

static void rendered(void *context, struct rptadv_catalog_forms forms)
{
    int *calls = context;
    const struct rptadv_catalog_text all[] = {forms.text, forms.tts, forms.morse};
    for (size_t i = 0; i < 3; ++i) {
        if (!all[i].data || all[i].len < 6 || all[i].len > 127) {
            return;
        }
        char text[128];
        memcpy(text, all[i].data, all[i].len);
        text[all[i].len] = '\0';
        if (!strstr(text, "506316")) {
            return;
        }
    }
    ++*calls;
}

static int check_projection(void **catalog, const struct rptadv_catalog_argument *peer)
{
    const struct rptadv_media_projection_descriptor *api = rptadv_media_projection_descriptor_v1();
    if (!api || api->struct_size < sizeof(*api) ||
        api->abi_version != RPTADV_MEDIA_PROJECTION_ABI_VERSION ||
        memcmp(api->capability, "rptadv.project\0", sizeof(api->capability)) ||
        !api->parse || !api->release_pattern || !api->parts || !api->project ||
        !api->inspect || !api->compile || !api->release_fragment || !api->render ||
        !api->fragment_eq || !api->warmup || !api->clone_pattern || !api->pattern_eq) {
        return 0;
    }
    const struct rptadv_projection_input input = {.locale = TEXT("en-US")};
    void *pattern = NULL, *fragment = NULL;
    uint32_t morse = 0;
    int calls = 0;
    if (api->project(catalog, &input) ||
        api->parse(TEXT("Station { $peer }"), &pattern)) {
        return 0;
    }
    const struct rptadv_projection_binding identity = {
        TEXT("peer"), RPTADV_PROJECTION_STANDARD, TEXT("peer-node-number")
    };
    const struct rptadv_projection_bindings declared = {&identity, 1};
    int ready = !api->compile(*catalog, pattern, declared, &morse, &fragment);
    api->release_pattern(pattern);
    const struct rptadv_projection_request request = {
        .fragment = fragment, .spoken = 1, .current = {peer, 1}
    };
    int ok = ready && morse && api->fragment_eq(fragment, fragment) &&
             !api->render(*catalog, &request, rendered, &calls) && calls == 1;
    api->release_fragment(fragment);
    return ok;
}

static int check_candidate(const struct rptadv_media_catalog_descriptor *api,
                           struct rptadv_catalog_text english)
{
    void *catalog = NULL;
    if (api->from_sources(TEXT("fr-CA"), english, TEXT("!!!"), &catalog) || !catalog) {
        return 1;
    }
    struct rptadv_catalog_info info;
    struct rptadv_catalog_text warning;
    const struct rptadv_catalog_argument peer = {
        TEXT("peer"), RPTADV_CATALOG_FORMS, 0.0,
        {TEXT("506316"), TEXT("506316"), TEXT("506316")}
    };
    int calls = 0;
    int ok = !api->inspect(catalog, &info) && info.speech_is_english && info.warning_count == 1 &&
             !api->warning(catalog, 0, &warning) && warning.len &&
             !api->format(catalog, TEXT("peer-connected-local"), &peer, 1, rendered, &calls) &&
             calls == 1 && check_projection(&catalog, &peer);
    api->destroy(catalog);
    return !ok;
}

int main(int argc, char **argv)
{
    const struct rptadv_media_catalog_descriptor *api = rptadv_media_catalog_descriptor_v1();
    if (!compatible(api) || argc != 2) {
        return 1;
    }
    struct rptadv_media_catalog_descriptor wrong = *api;
    --wrong.struct_size;
    if (compatible(&wrong)) {
        return 2;
    }
    wrong = *api;
    wrong.format = NULL;
    if (compatible(&wrong)) {
        return 2;
    }
    wrong = *api;
    wrong.format_bounded_attributes = NULL;
    if (compatible(&wrong)) {
        return 2;
    }
    wrong = *api;
    ++wrong.abi_version;
    void *failed = NULL;
    if (compatible(&wrong) ||
        api->from_sources(TEXT("en-US"), TEXT("!!!"), TEXT(""), &failed) !=
            RPTADV_CATALOG_INVALID_ENGLISH || failed) {
        return 2;
    }
    FILE *file = fopen(argv[1], "rb");
    if (!file) {
        return 3;
    }
    int result = 4;
    if (!fseek(file, 0, SEEK_END)) {
        long length = ftell(file);
        if (length > 0 && !fseek(file, 0, SEEK_SET)) {
            size_t size = (size_t)length;
            uint8_t *data = malloc(size);
            if (data && fread(data, 1, size, file) == size) {
                result = check_candidate(api, (struct rptadv_catalog_text){data, size});
            }
            free(data);
        }
    }
    fclose(file);
    return result;
}

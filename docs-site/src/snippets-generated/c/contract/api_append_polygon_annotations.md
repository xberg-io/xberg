---
id: fixture_c_api_append_polygon_annotations
language: c
target: c
requires: []
side_effect: safe
---

Add two polygon annotations to the first page in one update. Pass an input path and a new output path. The placement array uses zero-based page indices.

```c title="C"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#include "xberg.h"

static uint8_t *read_pdf(const char *path, uintptr_t *len) {
    FILE *file = fopen(path, "rb");
    if (file == NULL) {
        return NULL;
    }
    if (fseek(file, 0, SEEK_END) != 0) {
        fclose(file);
        return NULL;
    }
    long size = ftell(file);
    if (size <= 0 || (uintmax_t)size > SIZE_MAX || (uintmax_t)size > UINTPTR_MAX ||
        fseek(file, 0, SEEK_SET) != 0) {
        fclose(file);
        return NULL;
    }
    uint8_t *pdf = malloc((size_t)size);
    if (pdf == NULL || fread(pdf, 1, (size_t)size, file) != (size_t)size) {
        free(pdf);
        fclose(file);
        return NULL;
    }
    fclose(file);
    *len = (uintptr_t)size;
    return pdf;
}

int main(int argc, char **argv) {
    if (argc != 3) {
        fprintf(stderr, "Usage: %s input.pdf output.pdf\n", argv[0]);
        return EXIT_FAILURE;
    }
    uintptr_t pdf_len = 0;
    uint8_t *pdf = read_pdf(argv[1], &pdf_len);
    if (pdf == NULL) {
        fputs("Failed to read the input PDF\n", stderr);
        return EXIT_FAILURE;
    }

    const char *placements =
        "[{\"page_index\":0,\"annotation\":{\"contents\":\"First area\",\"vertices\":["
        "{\"x\":10,\"y\":10},{\"x\":100,\"y\":10},{\"x\":100,\"y\":100}]}},"
        "{\"page_index\":0,\"annotation\":{\"contents\":\"Second area\",\"vertices\":["
        "{\"x\":120,\"y\":10},{\"x\":210,\"y\":10},{\"x\":210,\"y\":100}]}}]";

    uint8_t *out_ptr = NULL;
    uintptr_t out_len = 0;
    uintptr_t out_cap = 0;
    int32_t status = xberg_append_polygon_annotations(
        pdf, pdf_len, placements, &out_ptr, &out_len, &out_cap);
    free(pdf);

    if (status != 0) {
        fputs("Failed to append polygon annotations\n", stderr);
        return EXIT_FAILURE;
    }

    FILE *output = fopen(argv[2], "wbx");
    if (output == NULL) {
        xberg_free_bytes(out_ptr, out_len, out_cap);
        fputs("Could not create the output PDF\n", stderr);
        return EXIT_FAILURE;
    }
    size_t written = fwrite(out_ptr, 1, (size_t)out_len, output);
    int closed = fclose(output);
    xberg_free_bytes(out_ptr, out_len, out_cap);
    if (written != (size_t)out_len || closed != 0) {
        fputs("Failed to write the output PDF\n", stderr);
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
```

---
id: fixture_c_embed_texts
language: c
target: c
requires: []
side_effect: safe
---

Embed two texts with the fast preset and print the vectors. The C API returns the vectors as JSON.

```c title="C"
#include <stdio.h>
#include <stdlib.h>
#include "xberg.h"

int main(void) {
    XbergHandle config_handle = xberg_embedding_config_from_json("{\"model\":{\"name\":\"fast\",\"type\":\"preset\"}}");
    if (!config_handle) {
        fputs("Failed to create embedding config\n", stderr);
        return EXIT_FAILURE;
    }
    char* vectors = xberg_embed_texts("[\"The cat sat on the mat.\",\"Quarterly revenue rose.\"]", config_handle, 1);
    if (!vectors) {
        fputs("Embedding failed\n", stderr);
        xberg_embedding_config_free(config_handle);
        return EXIT_FAILURE;
    }
    puts(vectors);
    xberg_free_string(vectors);
    xberg_embedding_config_free(config_handle);
    return EXIT_SUCCESS;
}
```

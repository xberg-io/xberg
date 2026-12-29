#include "xberg.h"
#include <stdlib.h>

uint32_t xberg_abi_version(void) {
    return 2;
}

uintptr_t xberg_clear_engine_caches(void) {
    /* The wrapper must reject the version before calling this entry point. */
    abort();
}

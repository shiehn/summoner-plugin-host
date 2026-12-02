#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>

void* GetPluginFactory(void) {
    return NULL;
}

bool ModuleExit(void) {
    // ModuleExit must never run if ModuleEntry did not succeed.
    abort();
}

#ifdef REFUSE_ENTRY
bool ModuleEntry(void* handle) {
    (void)handle;
    return false;
}
#endif

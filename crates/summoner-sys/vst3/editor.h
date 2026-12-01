#pragma once

#if defined(__APPLE__)
#include "editor/macos.h"
#elif defined(__linux__)
#include "editor/linux.h"
#else
#error "No VST3 editor platform implementation"
#endif

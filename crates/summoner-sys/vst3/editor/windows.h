#pragma once

// Windows has no plugin editor yet (the Win32 window comes later): every editor call is a typed Unsupported, as on
// Linux, never a made-up view.
class Vst3Editor {
public:
    int create(IEditController*, int32_t*, int32_t*, int32_t*) noexcept {
        return SUMMONER_VST3_UNSUPPORTED;
    }

    int attach(void*, void*, void*, void*) noexcept {
        return SUMMONER_VST3_UNSUPPORTED;
    }

    // The resize callback is a boolean predicate. Windows never opens a view yet.
    int resize(int, double*, double*) noexcept { return 0; }

    int close() noexcept { return SUMMONER_VST3_UNSUPPORTED; }
};

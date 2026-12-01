#pragma once

class Vst3Editor {
public:
    int create(IEditController*, int32_t*, int32_t*, int32_t*) noexcept {
        return SUMMONER_VST3_UNSUPPORTED;
    }

    int attach(void*, void*, void*, void*) noexcept {
        return SUMMONER_VST3_UNSUPPORTED;
    }

    // The resize callback is a boolean predicate. Linux never opens a view.
    int resize(int, double*, double*) noexcept { return 0; }

    int close() noexcept { return SUMMONER_VST3_UNSUPPORTED; }
};

#pragma once

#include "pluginterfaces/base/ipluginbase.h"
#include <string>

// Only the Rust bundle gate passes a path here. The caller releases the factory
// before close so that its virtual methods are still mapped.
class Vst3Module {
    void* handle = nullptr;
    bool (*exit)() = nullptr;

public:
    Steinberg::IPluginFactory* open(const char* bundle_path, std::string& why);
    void close();
};

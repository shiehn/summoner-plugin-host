#include "module.h"

#include <dlfcn.h>
#include <filesystem>

namespace {
using Entry = bool (*)(void*);
using Exit = bool (*)();
using Factory = Steinberg::IPluginFactory* (PLUGIN_API*)();

struct PendingModule {
    void* image;
    Exit entered = nullptr;

    ~PendingModule() {
        if (image == nullptr)
            return;
        try {
            if (entered != nullptr)
                entered();
        } catch (...) {
            // The module still has to be unmapped if its exit hook throws.
        }
        dlclose(image);
    }
};
}  // namespace

Steinberg::IPluginFactory* Vst3Module::open(const char* bundle_path, std::string& why) {
    const std::filesystem::path bundle(bundle_path);
    if (bundle.extension() != ".vst3") {
        why = "expected a .vst3 bundle";
        return nullptr;
    }
    const auto file = bundle / "Contents" / "x86_64-linux" / (bundle.stem().string() + ".so");
    PendingModule load{dlopen(file.c_str(), RTLD_NOW | RTLD_LOCAL)};
    if (load.image == nullptr) {
        const auto* message = dlerror();
        why = message == nullptr ? "cannot load the VST3 module" : message;
        return nullptr;
    }

    const auto entry = reinterpret_cast<Entry>(dlsym(load.image, "ModuleEntry"));
    const auto leave = reinterpret_cast<Exit>(dlsym(load.image, "ModuleExit"));
    const auto factory = reinterpret_cast<Factory>(dlsym(load.image, "GetPluginFactory"));
    if (entry == nullptr || leave == nullptr || factory == nullptr) {
        why = "the module lacks ModuleEntry, ModuleExit or GetPluginFactory";
        return nullptr;
    }
    if (!entry(load.image)) {
        why = "ModuleEntry failed";
        return nullptr;
    }
    load.entered = leave;
    auto* result = factory();
    if (result == nullptr) {
        why = "GetPluginFactory returned null";
        return nullptr;
    }

    handle = load.image;
    exit = leave;
    load.image = nullptr;
    return result;
}

void Vst3Module::close() {
    const PendingModule load{handle, exit};
    handle = nullptr;
    exit = nullptr;
}

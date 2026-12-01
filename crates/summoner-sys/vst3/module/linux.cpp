#include "module.h"

#include <dlfcn.h>
#include <algorithm>
#include <cctype>
#include <filesystem>

namespace {
// RTLD_LOCAL: the module's symbols never resolve another module's (or the host's) undefined symbols.
// RTLD_NODELETE: dlclose never unmaps the module, so a thread, a TLS destructor or a static destructor of the plugin that
// outlives ModuleExit still runs in mapped code. The mutation checks (never in a normal build, set by build.rs from
// --cfg) widen the scope or allow the unmap; tests/linux_module_loader.rs must fail under each.
#if defined(SUMMONER_MUTANT_DLOPEN_GLOBAL)
constexpr int kDlopenFlags = RTLD_NOW | RTLD_GLOBAL | RTLD_NODELETE;
#elif defined(SUMMONER_MUTANT_DLOPEN_DELETE)
constexpr int kDlopenFlags = RTLD_NOW | RTLD_LOCAL;
#else
constexpr int kDlopenFlags = RTLD_NOW | RTLD_LOCAL | RTLD_NODELETE;
#endif

// The bundle's extension, ASCII case-insensitively (as the bundle gate's own check).
bool is_vst3(const std::filesystem::path& bundle) {
    std::string ext = bundle.extension().string();
    std::transform(ext.begin(), ext.end(), ext.begin(), [](unsigned char c) { return static_cast<char>(std::tolower(c)); });
    return ext == ".vst3";
}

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
            // The module is still released if its exit hook throws.
        }
        dlclose(image);
    }
};
}  // namespace

Steinberg::IPluginFactory* Vst3Module::open(const char* bundle_path, std::string& why) {
    const std::filesystem::path bundle(bundle_path);
    if (!is_vst3(bundle)) {
        why = "expected a .vst3 bundle";
        return nullptr;
    }
    const auto file = bundle / "Contents" / "x86_64-linux" / (bundle.stem().string() + ".so");
    PendingModule load{dlopen(file.c_str(), kDlopenFlags)};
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

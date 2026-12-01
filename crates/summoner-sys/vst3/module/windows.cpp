#include "module.h"

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include <cstring>
#include <string_view>
#include <utility>

namespace {
using Entry = bool (*)();
using Exit = bool (*)();

bool local_absolute(std::wstring_view path) {
    const bool verbatim = path.substr(0, 4) == LR"(\\?\)";
    if (verbatim)
        path.remove_prefix(4);
    if (path.size() < 3)
        return false;
    const wchar_t drive = path[0];
    return ((drive >= L'A' && drive <= L'Z') || (drive >= L'a' && drive <= L'z')) &&
           path[1] == L':' && (path[2] == L'\\' || (!verbatim && path[2] == L'/'));
}

std::wstring wide(const char* path) {
    if (path == nullptr)
        return {};
    const int size = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, nullptr, 0);
    if (size == 0)
        return {};
    std::wstring result(static_cast<size_t>(size), L'\0');
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, result.data(), size) != size)
        return {};
    result.resize(static_cast<size_t>(size - 1));
    return result;
}

std::wstring module_path(std::wstring path) {
    if (path.compare(0, 4, LR"(\\?\)") != 0) {
        for (auto& ch : path) {
            if (ch == L'/')
                ch = L'\\';
        }
    }
    const auto last = path.find_last_not_of(L'\\');
    path.resize(last + 1);
    const auto name = path.substr(path.find_last_of(L'\\') + 1);
    if (name.size() <= 5 || CompareStringOrdinal(name.c_str() + name.size() - 5, 5, L".vst3", 5, TRUE) != CSTR_EQUAL)
        return {};
    // A bundle is a directory, never a single-file module and never a link or other reparse point (the bundle gate's
    // rule): anything else gives no path, so nothing is loaded.
    const DWORD attributes = GetFileAttributesW(path.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES || (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0 ||
        (attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
        return {};
    return path + LR"(\Contents\x86_64-win\)" + name;
}

template <typename Function>
Function symbol(HMODULE image, const char* name) {
    const auto address = GetProcAddress(image, name);
    if (address == nullptr)
        return nullptr;
    static_assert(sizeof(Function) == sizeof(address));
    Function function;
    std::memcpy(&function, &address, sizeof(function));
    return function;
}

struct PendingModule {
    HMODULE image;
    Exit entered = nullptr;

    ~PendingModule() {
        if (image == nullptr)
            return;
        try {
            if (entered != nullptr)
                entered();
        } catch (...) {
            // Keep the OS handle balanced if a module's exit hook throws.
        }
        FreeLibrary(image);
    }
};
}  // namespace

Steinberg::IPluginFactory* Vst3Module::open(const char* bundle_path, std::string& why) {
    if (handle != nullptr) {
        why = "a VST3 module is already open";
        return nullptr;
    }
    auto path = wide(bundle_path);
    if (!local_absolute(path)) {
        why = "expected an absolute local VST3 path in UTF-8";
        return nullptr;
    }
    const auto file = module_path(std::move(path));
    if (file.empty()) {
        why = "expected a .vst3 bundle directory";
        return nullptr;
    }

    PendingModule load{LoadLibraryExW(file.c_str(), nullptr,
                                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)};
    if (load.image == nullptr) {
        const auto error = GetLastError();
        why = "cannot load the VST3 module (Win32 error " + std::to_string(error) + ")";
        return nullptr;
    }
    // Keep the module mapped for the life of the process, as RTLD_NODELETE does on Linux: a plugin thread, timer or
    // fiber-local callback that outlives ExitDll then never runs in unmapped code. FreeLibrary at close leaves a
    // pinned module in place. A module that cannot be pinned is not used. The mutation check (never in a normal
    // build): no pin, so close unmaps it; tests/windows_module_loader.rs must fail.
#ifndef SUMMONER_MUTANT_LOADLIBRARY_UNPINNED
    HMODULE pinned = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                            reinterpret_cast<LPCWSTR>(load.image), &pinned)) {
        const auto error = GetLastError();
        why = "cannot keep the VST3 module mapped (Win32 error " + std::to_string(error) + ")";
        return nullptr;
    }
#endif

    const auto factory = symbol<GetFactoryProc>(load.image, "GetPluginFactory");
    if (factory == nullptr) {
        why = "the module lacks GetPluginFactory";
        return nullptr;
    }
    const auto entry = symbol<Entry>(load.image, "InitDll");
    if (entry != nullptr && !entry()) {
        why = "InitDll failed";
        return nullptr;
    }
    load.entered = symbol<Exit>(load.image, "ExitDll");
    auto* result = factory();
    if (result == nullptr) {
        why = "GetPluginFactory returned null";
        return nullptr;
    }

    handle = std::exchange(load.image, nullptr);
    exit = load.entered;
    return result;
}

void Vst3Module::close() {
    const PendingModule load{static_cast<HMODULE>(std::exchange(handle, nullptr)), std::exchange(exit, nullptr)};
}

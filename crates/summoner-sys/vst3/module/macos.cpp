#include "module.h"

#include <CoreFoundation/CoreFoundation.h>
#include <cstring>

using namespace Steinberg;

IPluginFactory* Vst3Module::open(const char* abs_path, std::string& why) {
    using BundleEntryFunc = bool (*)(CFBundleRef);
    using BundleExitFunc = bool (*)();
    CFURLRef url = CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault,
                                                           reinterpret_cast<const UInt8*>(abs_path),
                                                           CFIndex(std::strlen(abs_path)), true);
    if (url == nullptr) {
        why = "cannot make a URL of the path";
        return nullptr;
    }
    CFBundleRef bundle = CFBundleCreate(kCFAllocatorDefault, url);
    CFRelease(url);
    CFErrorRef e = nullptr;
    if (bundle == nullptr || !CFBundleLoadExecutableAndReturnError(bundle, &e)) {
        why = "cannot load the bundle";
        if (e != nullptr) {
            if (CFStringRef s = CFErrorCopyDescription(e)) {
                char buf[512];
                if (CFStringGetCString(s, buf, sizeof(buf), kCFStringEncodingUTF8))
                    why = buf;
                CFRelease(s);
            }
            CFRelease(e);
        }
        if (bundle != nullptr)
            CFRelease(bundle);
        return nullptr;
    }
    auto fn = [&](const char* name) {
        CFStringRef s = CFStringCreateWithCString(kCFAllocatorDefault, name, kCFStringEncodingASCII);
        void* p = CFBundleGetFunctionPointerForName(bundle, s);
        CFRelease(s);
        return p;
    };
    auto entry = reinterpret_cast<BundleEntryFunc>(fn("bundleEntry"));
    exit = reinterpret_cast<BundleExitFunc>(fn("bundleExit"));
    auto getFactory = reinterpret_cast<GetFactoryProc>(fn("GetPluginFactory"));
    if (entry == nullptr || exit == nullptr || getFactory == nullptr) {
        CFRelease(bundle);
        why = "the bundle lacks bundleEntry, bundleExit or GetPluginFactory";
        return nullptr;
    }
    if (!entry(bundle)) {
        CFRelease(bundle);
        why = "bundleEntry failed";
        return nullptr;
    }
    auto* factory = getFactory();
    if (!factory) {
        exit();
        CFRelease(bundle);
        why = "GetPluginFactory returned null";
        return nullptr;
    }
    handle = bundle;
    return factory;
}

void Vst3Module::close() {
    if (exit != nullptr)
        exit();
    if (handle != nullptr)
        CFRelease(static_cast<CFBundleRef>(handle));
}

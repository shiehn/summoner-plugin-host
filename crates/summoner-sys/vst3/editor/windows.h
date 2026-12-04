#pragma once

// Windows: the same view protocol as macOS, attached to an HWND (`kPlatformTypeHWND`): the child-owned top-level
// window's client area. The window's size functions come from the Win32 window backend, passed in at attach.
//
// The editor's IPlugFrame: a plugin's resizeView sets the window's content size
// through `setSize` (the window backend's set-size function, passed in at attach: this shim links no window code), then
// confirms with onSize at the size the window now has, unless that is a same-size re-entry from inside onSize
// (IPlugFrame::resizeView / IPlugView::onSize: a re-entry guard). Main thread only.
using SetSizeFn = int (*)(void* window, double w, double h);
using GetSizeFn = int (*)(void* window, double* w, double* h);
class PlugFrame final : public IPlugFrame {
public:
    IPlugView* view = nullptr;
    SetSizeFn setSize = nullptr;
    GetSizeFn getSize = nullptr;
    void* window = nullptr;
    bool inOnSize = false;
    tresult PLUGIN_API resizeView(IPlugView* v, ViewRect* r) override {
        if (v == nullptr || r == nullptr || v != view || setSize == nullptr)
            return kInvalidArgument;
        double ow = 0, oh = 0;
        if (getSize != nullptr)
            getSize(window, &ow, &oh);
        setSize(window, double(r->getWidth()), double(r->getHeight()));
        double nw = r->getWidth(), nh = r->getHeight();
        if (getSize != nullptr)
            getSize(window, &nw, &nh);
        if (nw != ow || nh != oh || !inOnSize) {
            ViewRect now(0, 0, int32(nw), int32(nh));
            inOnSize = true;
            view->onSize(&now);
            inOnSize = false;
        }
        return kResultTrue;
    }
    tresult PLUGIN_API queryInterface(const TUID iid, void** obj) override {
        if (FUnknownPrivate::iidEqual(iid, IPlugFrame::iid) || FUnknownPrivate::iidEqual(iid, FUnknown::iid)) {
            *obj = static_cast<IPlugFrame*>(this);
            return kResultOk;
        }
        *obj = nullptr;
        return kNoInterface;
    }
    uint32 PLUGIN_API addRef() override { return 1; }  // owned by the plugin record
    uint32 PLUGIN_API release() override { return 1; }
};

class Vst3Editor {
    IPtr<IPlugView> view;
    PlugFrame frame;

public:
    int create(IEditController* controller, int32_t* w, int32_t* h, int32_t* resizable) noexcept {
        return guarded([&] {
            if (!controller || view)
                return SUMMONER_VST3_REFUSED;
            IPlugView* v = controller->createView(ViewType::kEditor);
            if (v == nullptr)
                return SUMMONER_VST3_REFUSED;
            IPtr<IPlugView> created = owned(v);
            if (created->isPlatformTypeSupported(kPlatformTypeHWND) != kResultTrue)
                return SUMMONER_VST3_REFUSED;
            ViewRect r{};
            if (created->getSize(&r) != kResultOk)
                r = ViewRect(0, 0, 400, 300);
            *w = std::max(r.getWidth(), 10);
            *h = std::max(r.getHeight(), 10);
            *resizable = created->canResize() == kResultTrue ? 1 : 0;
            view = created;
            return SUMMONER_VST3_OK;
        });
    }

    int attach(void* hwnd, void* set_size, void* get_size, void* window) noexcept {
        return guarded([&] {
            if (!view || hwnd == nullptr)
                return SUMMONER_VST3_FAILED;
            frame.view = view.get();
            frame.setSize = reinterpret_cast<SetSizeFn>(set_size);
            frame.getSize = reinterpret_cast<GetSizeFn>(get_size);
            frame.window = window;
            view->setFrame(&frame);
            return view->attached(hwnd, kPlatformTypeHWND) == kResultOk ? SUMMONER_VST3_OK : SUMMONER_VST3_FAILED;
        });
    }

    int resize(int phase, double* w, double* h) noexcept {
        try {
            if (!view)
                return 0;
            ViewRect r(0, 0, int32(*w), int32(*h));
            if (phase == 0) {
                if (view->canResize() != kResultTrue)
                    return 0;
                view->checkSizeConstraint(&r);
                *w = r.getWidth();
                *h = r.getHeight();
                return 1;
            }
            frame.inOnSize = true;
            view->onSize(&r);
            frame.inOnSize = false;
            return 1;
        } catch (...) {
            frame.inOnSize = false;
            return 0;
        }
    }

    int close() noexcept {
        const int r = guarded([&] {
            if (!view)
                return SUMMONER_VST3_REFUSED;
            view->removed();
            view->setFrame(nullptr);
            return SUMMONER_VST3_OK;
        });
        view = nullptr;  // released here, after removed()
        frame = PlugFrame{};
        return r;
    }

};

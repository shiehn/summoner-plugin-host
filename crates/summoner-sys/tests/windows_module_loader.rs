//! Windows: the VST3 module loader (vst3/module/windows.cpp) keeps a module mapped once it has opened it (pinned: a
//! plugin thread, timer or callback that outlives `ExitDll` never runs in unmapped code). The module is a copy of a
//! system library (not one of the system's known DLLs) in a bundle under the lab's VST3 root: it has none of the VST3
//! entry points, so the open fails after the load, and the loader closes it. `--cfg mutant_loadlibrary_unpinned`
//! must fail this. Run with the `vst3` feature.
#![cfg(all(windows, feature = "vst3"))]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use summoner_sys::bundle::{Bundle, Format, allowed_root};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

const PROBE: &str = "summoner-loader-probe-";

#[test]
fn an_opened_module_stays_mapped_after_close() {
    let system = std::env::var("SystemRoot").expect("SystemRoot");
    let library = Path::new(&system).join("System32").join("version.dll");
    let root = allowed_root(Format::Vst3).expect("a dev build's VST3 root");
    // A pinned module's file stays in use until its process ends: an earlier run's probe is removed here, and this
    // run's is left for the next.
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(PROBE) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let name = format!("{PROBE}{}", std::process::id());
    let bundle = root.join(format!("{name}.vst3"));
    let dll = bundle
        .join("Contents")
        .join("x86_64-win")
        .join(format!("{name}.vst3"));
    std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
    std::fs::copy(&library, &dll).unwrap();

    let b = Bundle::check(&bundle, Format::Vst3).expect("the bundle gate admits the copy");
    let opened = summoner_sys::vst3::Module::open(&b);
    let wide: Vec<u16> = dll.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; the call only looks the module up among the loaded ones and takes no reference.
    let mapped = !unsafe { GetModuleHandleW(wide.as_ptr()) }.is_null();

    let err = opened.err().expect("version.dll is no VST3 module");
    assert!(
        format!("{err:?}").contains("lacks GetPluginFactory"),
        "the open got as far as the factory lookup: {err:?}"
    );
    assert!(mapped, "the loader unmapped the module when it closed it");
}

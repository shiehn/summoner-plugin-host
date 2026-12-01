//! Linux: the VST3 module loader (vst3/module/linux.cpp) keeps a module mapped once it has opened it
//! (`RTLD_NODELETE`: a plugin thread or destructor that outlives `ModuleExit` never runs in unmapped code) and keeps
//! its symbols out of the global scope (`RTLD_LOCAL`). The module is a copy of the system's zlib in a bundle under the
//! lab's VST3 root: it has none of the VST3 entry points, so the open fails after the `dlopen`, and the loader closes
//! it. `--cfg mutant_dlopen_delete` and `--cfg mutant_dlopen_global` must each fail this. Run with the `vst3` feature.
#![cfg(all(target_os = "linux", feature = "vst3"))]

use std::ffi::CString;
use std::path::Path;
use summoner_sys::bundle::{Bundle, Format, allowed_root};

const ZLIB: [&str; 3] = [
    "/usr/lib/x86_64-linux-gnu/libz.so.1",
    "/lib/x86_64-linux-gnu/libz.so.1",
    "/usr/lib64/libz.so.1",
];

fn global(symbol: &str) -> bool {
    let name = CString::new(symbol).unwrap();
    // SAFETY: a lookup in the global scope by a NUL-terminated name; the result is only compared with null.
    !unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) }.is_null()
}

#[test]
fn an_opened_module_stays_mapped_after_close_and_its_symbols_stay_local() {
    let zlib = ZLIB
        .iter()
        .map(Path::new)
        .find(|p| p.exists())
        .expect("the system's zlib");
    assert!(
        !global("zlibVersion"),
        "zlib is already in this process's global scope: the test cannot tell local from global"
    );
    let root = allowed_root(Format::Vst3).expect("a dev build's VST3 root");
    let name = format!("summoner-loader-probe-{}", std::process::id());
    let bundle = root.join(format!("{name}.vst3"));
    let so = bundle
        .join("Contents/x86_64-linux")
        .join(format!("{name}.so"));
    let _ = std::fs::remove_dir_all(&bundle);
    std::fs::create_dir_all(so.parent().unwrap()).unwrap();
    std::fs::copy(zlib, &so).unwrap();

    let b = Bundle::check(&bundle, Format::Vst3).expect("the bundle gate admits the copy");
    let opened = summoner_sys::vst3::Module::open(&b);
    let path = CString::new(so.to_str().unwrap()).unwrap();
    // SAFETY: RTLD_NOLOAD only looks the file up among the loaded modules; a non-null handle is closed below.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD) };
    let mapped = !handle.is_null();
    if mapped {
        // SAFETY: the handle RTLD_NOLOAD returned, closed once.
        unsafe { libc::dlclose(handle) };
    }
    let leaked = global("zlibVersion");
    let _ = std::fs::remove_dir_all(&bundle);

    let err = opened.err().expect("zlib is no VST3 module");
    assert!(
        format!("{err:?}").contains("ModuleEntry"),
        "the open got as far as the entry points: {err:?}"
    );
    assert!(
        mapped,
        "the loader unmapped the module when it closed it (RTLD_NODELETE)"
    );
    assert!(
        !leaked,
        "the module's symbols reached the global scope (RTLD_LOCAL)"
    );
}

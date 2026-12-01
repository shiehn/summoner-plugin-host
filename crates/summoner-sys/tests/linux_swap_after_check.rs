//! Linux: a bundle that passed the bundle gate and was then swapped for a link to another bundle is a STOP after the
//! load, never Clean. The post-load check resolves nothing below the dev fence (the gate proved it free of links), so
//! what the link points at is neither "inside the bundle" nor the bundle's executable. `--cfg
//! mutant_images_follow_bundle` (the check follows the link) must fail this. Its own test binary: a STOP refuses every
//! later load in the process. Run with the `vst3` feature.
#![cfg(all(target_os = "linux", feature = "vst3"))]

use std::ffi::CString;
use std::path::Path;
use summoner_sys::bundle::{Bundle, Format, LoadCheck, allowed_root, stops};

const ZLIB: [&str; 3] = [
    "/usr/lib/x86_64-linux-gnu/libz.so.1",
    "/lib/x86_64-linux-gnu/libz.so.1",
    "/usr/lib64/libz.so.1",
];

#[test]
fn a_bundle_swapped_for_a_link_after_the_gate_is_a_stop() {
    let zlib = ZLIB
        .iter()
        .map(Path::new)
        .find(|p| p.exists())
        .expect("the system's zlib");
    let name = format!("summoner-swap-probe-{}", std::process::id());
    let so_name = format!("{name}.so");
    let bundle = allowed_root(Format::Vst3)
        .expect("a dev build's VST3 root")
        .join(format!("{name}.vst3"));
    let _ = std::fs::remove_dir_all(&bundle);
    let _ = std::fs::remove_file(&bundle);
    std::fs::create_dir_all(bundle.join("Contents/x86_64-linux")).unwrap();
    std::fs::copy(zlib, bundle.join("Contents/x86_64-linux").join(&so_name)).unwrap();
    let b = Bundle::check(&bundle, Format::Vst3).expect("the bundle gate admits it");

    // The swap: the checked bundle becomes a link to a bundle of the same shape outside the lab.
    let elsewhere = std::env::temp_dir()
        .join(format!("summoner-swap-{}", std::process::id()))
        .join(format!("{name}.vst3"));
    let _ = std::fs::remove_dir_all(elsewhere.parent().unwrap());
    std::fs::create_dir_all(elsewhere.join("Contents/x86_64-linux")).unwrap();
    std::fs::copy(zlib, elsewhere.join("Contents/x86_64-linux").join(&so_name)).unwrap();
    std::fs::remove_dir_all(&bundle).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &bundle).unwrap();

    let check = LoadCheck::begin().expect("no STOP yet in this process");
    let through_link = CString::new(
        bundle
            .join("Contents/x86_64-linux")
            .join(&so_name)
            .to_str()
            .unwrap(),
    )
    .unwrap();
    // SAFETY: a NUL-terminated path; the image is left loaded (this process ends with the test).
    let handle = unsafe { libc::dlopen(through_link.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    assert!(!handle.is_null(), "the swapped-in image loads");
    let verdict = check.finish(&b);

    let _ = std::fs::remove_file(&bundle);
    let _ = std::fs::remove_dir_all(elsewhere.parent().unwrap());
    assert!(
        verdict.is_err(),
        "a bundle swapped for a link after the gate passed the post-load check"
    );
    assert_eq!(stops(), 1, "and it is counted as a STOP");
}

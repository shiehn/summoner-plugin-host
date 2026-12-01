//! Windows: the plugin gate against junctions and hard links. The unix twins are lab_gate.rs and release_loading.rs,
//! which use symbolic links; creating one on Windows takes a privilege these tests do not take, a junction does not
//! (`mklink /J`). A junction is a name-surrogate reparse point, which `symlink_metadata` reports as a link, so:
//! - the development gate refuses one wherever it is (the bundle, a folder on the way, inside the bundle), and a hard
//!   link inside the bundle;
//! - the release policy follows one inside the lab, and checks the target against the lab fence segment by segment,
//!   before it is touched; a target out of the lab, or into it spelled in another case, is refused.
//!
//! Not here yet: the unix files' file-access recorder, which proves a refusal touched nothing outside the lab (the
//! Windows recorder is a later step). Every path is built from `CARGO_MANIFEST_DIR`, never canonicalized (that gives
//! a verbatim `\\?\` path, which the gate never takes as plain).
#![cfg(windows)]
use std::path::{Path, PathBuf};
use std::process::Command;
use summoner_sys::bundle::{Bundle, Format, Refusal};

/// This repo's root (the manifest's grandparent, by its components: no `..` in it).
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_path_buf()
}

/// A junction at `link` to `target` (which need not exist: making one never touches its target), and the check that
/// std reports it as a link, which every assertion below rests on.
fn junction(link: &Path, target: &Path) {
    let out = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "mklink /J {}: {}",
        link.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let m = std::fs::symlink_metadata(link).unwrap();
    assert!(
        m.file_type().is_symlink(),
        "a junction is reported as a link"
    );
}

/// A bundle-shaped directory at `b` with its executable; returns the executable's path.
fn bundle(b: &Path) -> PathBuf {
    let bin = b.join(r"Contents\x86_64-win");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join(b.file_name().unwrap());
    std::fs::write(&exe, b"not a plugin").unwrap();
    exe
}

/// Removes the paths on drop (a junction by `remove_dir`, which removes the junction, not its target).
struct Cleanup(Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let is_link = std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
            let _ = if is_link {
                std::fs::remove_dir(p)
            } else {
                std::fs::remove_dir_all(p)
            };
        }
    }
}

fn check(p: &Path) -> Result<PathBuf, Refusal> {
    Bundle::check(p, Format::Vst3).map(|b| b.path().to_path_buf())
}

/// The development gate: the control passes; the bundle a junction, a junction inside it, a hard-linked executable
/// and a junction on the way are each refused as what they are; a `..` climb is refused lexically.
#[cfg(not(feature = "release-loading"))]
#[test]
fn the_development_gate_refuses_junctions_and_hard_links() {
    let tag = std::process::id();
    let root = summoner_sys::bundle::allowed_root(Format::Vst3).expect("built in the lab env");
    let fixtures = repo().join(format!(r"target.noindex\gate-fixtures-{tag}"));
    let tree = root.join(format!("gate-test-{tag}"));
    let dirlink = root.join(format!("gate-dirlink-{tag}"));
    let _clean = Cleanup(vec![dirlink.clone(), tree.clone(), fixtures.clone()]);
    // The "plugin folder" is a lab directory named like one, never the real folder.
    let fake = fixtures.join(r"Program Files\Common Files\VST3\Fake.vst3");
    let fake_exe = bundle(&fake);
    std::fs::create_dir_all(&tree).unwrap();
    let good = tree.join("good.vst3");
    bundle(&good);
    junction(&tree.join("link.vst3"), &fake);
    let inner = tree.join("inner-link.vst3");
    bundle(&inner);
    junction(&inner.join(r"Contents\Resources"), &fake.join("Contents"));
    let hard = tree.join("hard.vst3");
    let hard_exe = bundle(&hard);
    std::fs::remove_file(&hard_exe).unwrap();
    std::fs::hard_link(&fake_exe, &hard_exe).unwrap();
    junction(&dirlink, &tree);

    assert_eq!(check(&good), Ok(good.clone()), "the control");
    assert_eq!(
        check(&tree.join("link.vst3")),
        Err(Refusal::Symlink(tree.join("link.vst3")))
    );
    assert_eq!(
        check(&inner),
        Err(Refusal::Symlink(inner.join(r"Contents\Resources")))
    );
    assert_eq!(check(&hard), Err(Refusal::HardLink(hard_exe)));
    assert_eq!(
        check(&dirlink.join("good.vst3")),
        Err(Refusal::Symlink(dirlink.clone()))
    );
    let climb = PathBuf::from(format!(
        r"{}\..\..\gate-fixtures-{tag}\Program Files\Common Files\VST3\Fake.vst3",
        root.display()
    ));
    assert_eq!(check(&climb), Err(Refusal::NotLexical));
}

/// The release policy: a junction inside the lab is followed (to a bundle, a folder on the way, a chain) and the
/// target is what is checked; a junction to a non-bundle, a loop and a dangling one are refused; a junction out of
/// the lab is refused at its first segment outside the fence, before that segment is touched, and so is one back
/// into the lab spelled in another case (segments compare exactly: never admitted).
#[cfg(feature = "release-loading")]
#[test]
fn the_release_policy_follows_junctions_in_the_lab_and_refuses_one_out_of_it() {
    let s = repo().join(format!(
        r"target.noindex\tmp\release-loading-win-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&s);
    let _clean = Cleanup(vec![s.clone()]);
    let real = s.join(r"real\x.vst3");
    bundle(&real);
    junction(&s.join("abs.vst3"), &real);
    junction(&s.join("dirlink"), &s.join("real"));
    junction(&s.join("chain.vst3"), &s.join("abs.vst3"));
    for p in ["abs.vst3", r"dirlink\x.vst3", "chain.vst3"] {
        assert_eq!(check(&s.join(p)), Ok(real.clone()), "{p}");
    }
    junction(&s.join("notabundle.vst3"), &s.join("real"));
    assert_eq!(
        check(&s.join("notabundle.vst3")),
        Err(Refusal::Extension(s.join("real")))
    );
    junction(&s.join("loop.vst3"), &s.join("loop.vst3"));
    assert_eq!(
        check(&s.join("loop.vst3")),
        Err(Refusal::LinkLoop(s.join("loop.vst3")))
    );
    junction(&s.join("dangling.vst3"), &s.join("gone.vst3"));
    assert_eq!(
        check(&s.join("dangling.vst3")),
        Err(Refusal::NotABundle(s.join("gone.vst3")))
    );
    // Out of the lab: the system's VST3 folder (only named: the link's target is never touched).
    junction(
        &s.join("out-system.vst3"),
        Path::new(r"C:\Program Files\Common Files\VST3\Any.vst3"),
    );
    assert_eq!(
        check(&s.join("out-system.vst3")),
        Err(Refusal::OutsideLab(PathBuf::from(r"C:\Program Files")))
    );
    // Into the lab, spelled in another case: the same folder on NTFS, but not the fence's segments.
    let lower = PathBuf::from(real.display().to_string().to_lowercase());
    junction(&s.join("cased.vst3"), &lower);
    assert_eq!(
        check(&s.join("cased.vst3")),
        Err(Refusal::OutsideLab(PathBuf::from(r"c:\")))
    );
}

/// Out of the lab by its text alone: the system's and the user's plugin folders are refused before any syscall.
#[test]
fn paths_out_of_the_lab_are_refused() {
    let home = Path::new(env!("SUMMONER_DEV_PLUGIN_ROOTS"))
        .parent()
        .unwrap();
    for p in [
        PathBuf::from(r"C:\Program Files\Common Files\VST3\Any.vst3"),
        home.join(r"AppData\Local\Programs\Common\VST3\Any.vst3"),
    ] {
        // The development gate: outside its roots; the release policy: outside the lab fence (the whole path, by its text).
        #[cfg(not(feature = "release-loading"))]
        let want = Refusal::OutsideRoot;
        #[cfg(feature = "release-loading")]
        let want = Refusal::OutsideLab(p.clone());
        assert_eq!(check(&p), Err(want), "{}", p.display());
    }
}

/// A module loaded through a junction is listed by the file actually mapped, not by the path given to the loader:
/// a junction swapped between the gate's check and the load cannot pass the post-load image check. The module is a
/// copy of a system library under a lab name (no plugin is loaded).
/// `--cfg mutant_images_loader_name` must fail this.
#[test]
fn a_module_loaded_through_a_junction_is_listed_by_its_real_file() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    let root = repo().join(format!(
        r"target.noindex\module-swap-{}",
        std::process::id()
    ));
    let _clean = Cleanup(vec![root.join("link"), root.clone()]);
    let real = root.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let sys = std::env::var("SystemRoot").expect("SystemRoot");
    let dll = real.join("summoner-swapcheck.dll");
    std::fs::copy(Path::new(&sys).join(r"System32\version.dll"), &dll).unwrap();
    let link = root.join("link");
    junction(&link, &real);
    let via = link.join("summoner-swapcheck.dll");
    let wide: Vec<u16> = via.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; the module is freed below.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    assert!(!module.is_null(), "{}", std::io::Error::last_os_error());
    let lower = |p: &Path| p.to_string_lossy().to_lowercase();
    let listed: Vec<String> = summoner_sys::images::try_loaded()
        .expect("the module list")
        .iter()
        .map(|p| lower(p))
        .collect();
    // SAFETY: the module loaded above, freed once.
    unsafe { FreeLibrary(module) };
    assert!(
        listed.contains(&lower(&dll)),
        "the real file is listed: {listed:?}"
    );
    assert!(
        !listed.iter().any(|p| p.starts_with(&lower(&link))),
        "never the junction's path: {listed:?}"
    );
}

/// The development fence compares segments exactly: a real bundle reached by a case variant of the fence (the same
/// folder on a case-insensitive file system) is refused lexically, while its own spelling is admitted.
/// `--cfg mutant_fence_case_insensitive` must fail this.
#[cfg(not(feature = "release-loading"))]
#[test]
fn a_case_variant_of_the_fence_is_refused() {
    let fence = summoner_sys::bundle::dev_fence().expect("built in the lab env");
    let root = summoner_sys::bundle::allowed_root(Format::Vst3).expect("built in the lab env");
    let tree = root.join(format!("case-test-{}", std::process::id()));
    let _clean = Cleanup(vec![tree.clone()]);
    let good = tree.join("good.vst3");
    bundle(&good);
    assert_eq!(check(&good), Ok(good.clone()), "the control");
    let s = good.to_str().unwrap();
    assert!(s.starts_with(fence), "{s} under {fence}");
    let flipped: String = fence
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    let variant = PathBuf::from(format!("{flipped}{}", &s[fence.len()..]));
    assert!(std::fs::metadata(&variant).is_ok(), "the same folder");
    assert_eq!(check(&variant), Err(Refusal::OutsideRoot));
}

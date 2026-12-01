//! The plugin gate's tests with unix's own fixtures (`/` paths, the macOS plugin and system folders and images), as
//! they were before the gate took other OSes' paths.
use super::*;

/// A shipped build (no development root) does not walk the bundle's inside; a development build does (the development gate's walk). The
/// same lab-scratch copy of the test gain plugin, a symlink and a hard link inside it (both pointing inside the bundle),
/// judged both ways. The shipped variant has no fence, so only lab paths are given to it, and nothing it follows
/// leaves the bundle.
#[cfg(feature = "release-loading")]
#[test]
fn a_shipped_build_does_not_walk_the_inside_and_a_lab_build_does() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let gain = repo.join("target.noindex/plugins/vst3/summoner-lab-gain.vst3");
    let s = repo
        .join(format!(
            "target.noindex/tmp/g3-no-walk-{}",
            std::process::id()
        ))
        .to_path_buf();
    let _ = std::fs::remove_dir_all(&s);
    std::fs::create_dir_all(&s).unwrap();
    let s = s.canonicalize().unwrap();
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            let t = e.file_type().unwrap();
            if t.is_dir() {
                copy(&e.path(), &to.join(e.file_name()));
            } else {
                assert!(t.is_file(), "{:?}", e.path());
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }
    let b = s.join("summoner-lab-gain.vst3");
    copy(&gain, &b);
    let lab = dev_fence();
    let link = b.join("Contents/Resources-link");
    std::os::unix::fs::symlink("MacOS", &link).unwrap();
    let shipped = |p: &Path| Bundle::check_release_in(p, Format::Vst3, None).map(|x| x.path);
    let labbed = |p: &Path| Bundle::check_release_in(p, Format::Vst3, lab).map(|x| x.path);
    assert_eq!(labbed(&b).unwrap_err(), Refusal::Symlink(link.clone()));
    assert_eq!(
        shipped(&b).unwrap(),
        b,
        "no walk: the inside link is not looked at"
    );
    std::fs::remove_file(&link).unwrap();
    let plist = b.join("Contents/Info.plist");
    std::fs::hard_link(&plist, s.join("plist.hard")).unwrap();
    assert_eq!(labbed(&b).unwrap_err(), Refusal::HardLink(plist));
    assert_eq!(
        shipped(&b).unwrap(),
        b,
        "no walk: the hard link is not looked at"
    );
    // Everything else of the policy is the same without a development root: the lexical and extension refusals, and the
    // resolved path a directory with the extension.
    assert_eq!(
        shipped(&s.join("x/../summoner-lab-gain.vst3")).unwrap_err(),
        Refusal::NotLexical
    );
    assert_eq!(
        shipped(&s.join("summoner-lab-gain.vst")).unwrap_err(),
        Refusal::Extension(s.join("summoner-lab-gain.vst"))
    );
    let file = s.join("file.vst3");
    std::fs::write(&file, b"not a bundle").unwrap();
    assert!(shipped(&file).is_err(), "a regular file is not a bundle");
    std::fs::remove_dir_all(&s).unwrap();
}

/// Report only: the post-load decision on made-up image lists (nothing is
/// loaded). A foreign image (a vendor framework, a shell plugin's engine) is a Report in a shipped build and a
/// STOP in a development build; a load that brought no image of the bundle is a STOP in both; system images and the
/// bundle's own are clean in both; an image already loaded before is never foreign.
#[test]
fn report_only_in_a_shipped_build_stop_in_a_lab_build() {
    let b = Path::new("/Library/Audio/Plug-Ins/VST3/Some.vst3");
    let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let before = v(&["/usr/lib/libSystem.B.dylib", "/opt/old/libalready.dylib"]);
    let exe = "/Library/Audio/Plug-Ins/VST3/Some.vst3/Contents/MacOS/Some";
    let fw = "/Library/Frameworks/Vendor.framework/Versions/A/Vendor";
    let sys = "/usr/lib/system-math";
    let after = |xs: &[&str]| [before.clone(), v(xs)].concat();
    for shipped in [true, false] {
        let j = |xs: &[&str]| {
            let after = after(xs);
            let present = after
                .iter()
                .any(|i| Path::new(i).starts_with(b) && lexical_segments(i).is_some());
            judge(&before, &after, b, present, shipped, |image| {
                image.starts_with("/usr/lib/")
            })
        };
        assert_eq!(j(&[exe]), Verdict::Clean, "the bundle's own");
        assert_eq!(j(&[exe, sys]), Verdict::Clean, "and the system's");
        let foreign = j(&[exe, sys, fw]);
        if shipped {
            assert_eq!(
                foreign,
                Verdict::Report(v(&[fw])),
                "shipped: reported, loads"
            );
        } else {
            assert_eq!(foreign, Verdict::Stop(v(&[fw])), "lab: a STOP");
        }
        assert!(
            matches!(j(&[fw]), Verdict::Stop(_)),
            "no image of the bundle: a STOP in every build"
        );
        assert!(
            matches!(
                j(&["/Library/Audio/Plug-Ins/VST3/Some.vst3/../x/y"]),
                Verdict::Stop(_)
            ),
            "a non-plain path is not inside"
        );
    }
    // This build (a development build: SUMMONER_DEV_PLUGIN_ROOTS compiled in) is never report-only.
    assert!(!report_only());
}

#[test]
fn lexical_refusals_touch_nothing() {
    for p in [
        "relative/x.component",
        "/a/./b.component",
        "/a/../b.component",
        "/a//b.component",
        "/a/b.component/",
    ] {
        assert_eq!(lexical_segments(p), None, "{p}");
    }
    assert_eq!(
        lexical_segments("/a/b.component"),
        Some(vec!["a", "b.component"])
    );
}

/// The fence is lexical and decides alone: a repo outside it has no build roots, one under it has both.
/// Mutant: `mutant_dev_roots_unfenced` turns it red.
#[test]
fn a_root_outside_the_dev_fence_is_no_root() {
    for f in [Format::Au, Format::Vst3] {
        assert_eq!(allowed_root_in("/dev/fence", "/elsewhere/repo", f), None);
        assert_eq!(allowed_root_in("/dev/fence", "/dev/fenced/repo", f), None);
        assert_eq!(allowed_root_in("/dev/fence", "/dev", f), None);
        assert_eq!(
            allowed_root_in("/dev/fence", "/dev/fence/repo", f),
            Some(PathBuf::from(format!(
                "/dev/fence/repo/target.noindex/plugins/{}",
                f.dir()
            )))
        );
        assert_eq!(allowed_root_in("dev/fence", "/dev/fence/repo", f), None);
    }
}

#[test]
fn outside_the_root_is_refused_lexically() {
    let fence = dev_fence().expect("the tests are built with SUMMONER_DEV_PLUGIN_ROOTS");
    let home = Path::new(fence).parent().unwrap().display().to_string();
    for p in [
        format!("{home}/Library/Audio/Plug-Ins/Components/Any.component"),
        "/Library/Audio/Plug-Ins/Components/Any.component".into(),
        "/System/Library/Components/Any.component".into(),
    ] {
        assert_eq!(
            Bundle::check_dev(Path::new(&p), Format::Au).unwrap_err(),
            Refusal::OutsideRoot,
            "{p}"
        );
    }
    let au = allowed_root(Format::Au).unwrap();
    let climb = format!("{}/../../../x.component", au.display());
    assert_eq!(
        Bundle::check_dev(Path::new(&climb), Format::Au).unwrap_err(),
        Refusal::NotLexical
    );
    let wrong_ext = format!("{}/x.vst3", au.display());
    assert_eq!(
        Bundle::check_dev(Path::new(&wrong_ext), Format::Au).unwrap_err(),
        Refusal::OutsideRoot
    );
}

/// A pin whose bundle holds `Icon\r` (and names `shasum` escapes) verifies against the
/// manifest `shasum -a 256` itself writes, run inside the pin; one changed byte is refused.
/// The scratch pin lives in this repo's target.noindex/tmp, never under the real pins.
/// Mutation: `mutant_manifest_strips_cr` fails it.
#[test]
fn a_pin_with_an_icon_cr_file_verifies_against_shasums_own_manifest() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let s = repo.join(format!(
        "target.noindex/tmp/pin-check-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&s);
    let stage = s.join("stage");
    let contents = stage.join("vst3/X.vst3/Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::write(contents.join("Info.plist"), b"<plist/>").unwrap();
    std::fs::write(contents.join("MacOS/X"), b"exe").unwrap();
    std::fs::write(stage.join("vst3/X.vst3/Icon\r"), b"").unwrap();
    std::fs::write(contents.join("back\\slash"), b"b").unwrap();
    std::fs::write(contents.join("new\nline"), b"n").unwrap();
    let mut files = Vec::new();
    files_under(&stage, &stage, &mut files).unwrap();
    let mut names: Vec<String> = files
        .iter()
        .map(|f| format!("./{}", f.to_str().unwrap()))
        .collect();
    names.sort();
    let out = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .args(&names)
        .current_dir(&stage)
        .output()
        .unwrap();
    assert!(out.status.success(), "shasum");
    let manifest = out.stdout;
    assert!(
        manifest.windows(6).any(|w| w == b"Icon\r\n"),
        "shasum writes the \\r raw"
    );
    assert_eq!(
        manifest.iter().filter(|&&c| c == b'\n').count(),
        5,
        "one line per file (the newline name escaped)"
    );
    std::fs::write(stage.join("manifest.sha256"), &manifest).unwrap();
    let pin = s.join(&crate::sha256::hex(&manifest)[..8]);
    std::fs::rename(&stage, &pin).unwrap();
    let bundle = pin.join("vst3/X.vst3");
    assert_eq!(verify_pin(&pin, &bundle), Ok(()));
    let icon = bundle.join("Icon\r");
    std::fs::write(&icon, b"x").unwrap();
    assert_eq!(verify_pin(&pin, &bundle), Err(Refusal::PinMismatch(icon)));
    std::fs::remove_dir_all(&s).unwrap();
}

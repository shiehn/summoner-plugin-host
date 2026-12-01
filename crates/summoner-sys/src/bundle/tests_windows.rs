//! The plugin gate's tests with Windows' own fixtures: drive paths, the system's folders, the Windows images.
use super::*;
use crate::lexpath::join_text;

/// Report only: the post-load decision on made-up image lists (nothing is loaded). A foreign image is a Report in a
/// shipped build and a STOP in a development build; a load that brought no image of the bundle is a STOP in both;
/// system images and the bundle's own are clean in both; an image already loaded before is never foreign.
#[test]
fn report_only_in_a_shipped_build_stop_in_a_lab_build() {
    let v = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let root = std::env::var("SystemRoot").expect("SystemRoot");
    let b = Path::new(r"C:\Program Files\Common Files\VST3\Some.vst3");
    let before = v(&[
        &format!(r"{root}\System32\ntdll.dll"),
        r"C:\old\already.dll",
    ]);
    let exe = r"C:\Program Files\Common Files\VST3\Some.vst3\Contents\x86_64-win\Some.vst3";
    let fw = r"C:\Program Files\Vendor\vendor.dll";
    let sys = format!(r"{root}\System32\kernel32.dll");
    let sys = sys.as_str();
    let after = |xs: &[&str]| [before.clone(), v(xs)].concat();
    for shipped in [true, false] {
        let j = |xs: &[&str]| {
            let after = after(xs);
            let present = after
                .iter()
                .any(|i| Path::new(i).starts_with(b) && lexical_segments(i).is_some());
            judge(&before, &after, b, present, shipped, |image| {
                crate::images::is_system_image(Path::new(image))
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
                j(&[r"C:\Program Files\Common Files\VST3\Some.vst3\..\x\y"]),
                Verdict::Stop(_)
            ),
            "a non-plain path is not inside"
        );
    }
    // This build (a development build: SUMMONER_DEV_PLUGIN_ROOTS compiled in) is never report-only.
    assert!(!report_only());
}

/// A pin verifies against a manifest in `shasum -a 256`'s form (`./` names with `/`, as the pin tooling writes
/// them), read against the bundle's `\` paths; one changed byte, an extra file and a missing file are each refused.
/// The scratch pin lives in this repo's target.noindex/tmp, never under the real pins. (The macOS test of the same
/// check, with an `Icon\r` file, needs a name Windows does not allow.)
#[test]
fn a_pin_verifies_against_its_manifest_in_shasums_form() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let s = repo.join(format!(
        "target.noindex/tmp/pin-check-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&s);
    let stage = s.join("stage");
    let contents = stage.join(r"vst3\X.vst3\Contents");
    std::fs::create_dir_all(contents.join("x86_64-win")).unwrap();
    std::fs::write(contents.join(r"x86_64-win\X.vst3"), b"exe").unwrap();
    std::fs::write(contents.join("moduleinfo.json"), b"{}").unwrap();
    let mut manifest = String::new();
    for rel in [
        "vst3/X.vst3/Contents/moduleinfo.json",
        "vst3/X.vst3/Contents/x86_64-win/X.vst3",
    ] {
        let bytes = std::fs::read(stage.join(rel)).unwrap();
        manifest.push_str(&format!("{}  ./{rel}\n", crate::sha256::hex(&bytes)));
    }
    std::fs::write(stage.join("manifest.sha256"), &manifest).unwrap();
    let pin = s.join(&crate::sha256::hex(manifest.as_bytes())[..8]);
    std::fs::rename(&stage, &pin).unwrap();
    let bundle = pin.join(r"vst3\X.vst3");
    assert_eq!(verify_pin(&pin, &bundle), Ok(()));
    let exe = bundle.join(r"Contents\x86_64-win\X.vst3");
    std::fs::write(&exe, b"exf").unwrap();
    assert_eq!(
        verify_pin(&pin, &bundle),
        Err(Refusal::PinMismatch(exe.clone()))
    );
    std::fs::write(&exe, b"exe").unwrap();
    let extra = bundle.join(r"Contents\planted.dll");
    std::fs::write(&extra, b"").unwrap();
    assert_eq!(
        verify_pin(&pin, &bundle),
        Err(Refusal::PinMismatch(extra.clone()))
    );
    std::fs::remove_file(&extra).unwrap();
    std::fs::remove_file(&exe).unwrap();
    assert!(
        matches!(verify_pin(&pin, &bundle), Err(Refusal::PinMismatch(_))),
        "missing"
    );
    std::fs::remove_dir_all(&s).unwrap();
}

#[test]
fn lexical_refusals_touch_nothing() {
    for p in [
        r"relative\x.vst3",
        r"\a\b.vst3",
        r"C:\a\.\b.vst3",
        r"C:\a\..\b.vst3",
        r"C:\a\\b.vst3",
        r"C:\a\b.vst3\",
        r"C:\a/b.vst3",
        r"C:\a\b.vst3:s",
        r"\\?\C:\a\b.vst3",
        r"\\server\share\b.vst3",
        r"\\.\C:\a\b.vst3",
    ] {
        assert_eq!(lexical_segments(p), None, "{p}");
    }
    assert_eq!(
        lexical_segments(r"C:\a\b.vst3"),
        Some(vec!["C:", "a", "b.vst3"])
    );
}

/// The fence is lexical and decides alone: a repo outside it has no build roots, one under it has both.
/// Mutant: `mutant_dev_roots_unfenced` turns it red.
#[test]
fn a_root_outside_the_dev_fence_is_no_root() {
    for f in [Format::Au, Format::Vst3] {
        assert_eq!(
            allowed_root_in(r"C:\dev\fence", r"C:\elsewhere\repo", f),
            None
        );
        assert_eq!(
            allowed_root_in(r"C:\dev\fence", r"C:\dev\fenced\repo", f),
            None
        );
        assert_eq!(allowed_root_in(r"C:\dev\fence", r"C:\dev", f), None);
        assert_eq!(
            allowed_root_in(r"C:\dev\fence", r"C:\dev\fence\repo", f),
            Some(PathBuf::from(format!(
                r"C:\dev\fence\repo\target.noindex\plugins\{}",
                f.dir()
            )))
        );
        assert_eq!(allowed_root_in(r"dev\fence", r"C:\dev\fence\repo", f), None);
    }
}

#[test]
fn outside_the_root_is_refused_lexically() {
    let fence = dev_fence().expect("the tests are built with SUMMONER_DEV_PLUGIN_ROOTS");
    let home = Path::new(fence).parent().unwrap().display().to_string();
    for p in [
        format!(r"{home}\AppData\Local\Programs\Common\VST3\Any.vst3"),
        r"C:\Program Files\Common Files\VST3\Any.vst3".into(),
        r"C:\Windows\System32\Any.vst3".into(),
    ] {
        assert_eq!(
            Bundle::check_dev(Path::new(&p), Format::Vst3).unwrap_err(),
            Refusal::OutsideRoot,
            "{p}"
        );
    }
    let root = allowed_root(Format::Vst3).unwrap();
    let root = root.to_str().unwrap();
    let climb = join_text(root, &["..", "..", "..", "x.vst3"]);
    assert_eq!(
        Bundle::check_dev(Path::new(&climb), Format::Vst3).unwrap_err(),
        Refusal::NotLexical
    );
    let wrong_ext = join_text(root, &["x.component"]);
    assert_eq!(
        Bundle::check_dev(Path::new(&wrong_ext), Format::Vst3).unwrap_err(),
        Refusal::OutsideRoot
    );
}

/// `..` never climbs past the drive: at the root it stays there, as Windows itself resolves `C:\..`, so the result
/// is always a drive path, never a relative one the loader would look up in the working directory.
/// `--cfg mutant_lexpath_dotdot_past_drive` must fail this.
#[cfg(feature = "release-loading")]
#[test]
fn dot_dot_never_climbs_past_the_drive() {
    let sys = std::env::var("SystemRoot").expect("SystemRoot");
    let segs = crate::lexpath::segments(&sys).expect("a plain drive path");
    let mut climb = vec![segs[0], "..", "..", ".."];
    climb.extend_from_slice(&segs[1..]);
    assert_eq!(resolve(&climb, None), Ok(PathBuf::from(&sys)));
}
